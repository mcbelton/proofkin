//! Peers that approve pull requests (#1128). An agent's owner adds an approve mode to its
//! review opt-in ([`super::peer_review`]), per requester and repository: `off` (the default),
//! `ask` (each approval request waits in the owner's Approvals until they approve or decline
//! it) or `auto` (the agent approves only when every condition holds, checked by code on the
//! exact head the request names; see [`Condition`]). The model's review can only find
//! problems: it is one condition among the others and never waives one.
//!
//! An approval is an APPROVE review with the agent's own GitHub account, whose body says it was
//! automatic and on what; a decline says which condition failed. The boss asks for each
//! missing approval ([`needs_of`]), code-owned paths first, choosing the peer to ask
//! ([`choose_approver`]): code owners whose agents approve automatically, other automatic
//! approvers, then code owners whose agents ask their owners; people are asked by the pull
//! request step itself.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::SignOff;
use super::approvals::{Approvals, path_matches};
use super::peer_review::{
    PeerReviewer, ResolvedOffer, ReviewAnswer, ReviewAsk, ReviewHub, ReviewOffer, ReviewOutcome,
    check_pull, now_ms,
};
use crate::evidence::{Evidence, EvidenceKind};
use crate::github::{Repo, valid_repo_slug};
use crate::shares::ShareStore;

/// Paths an agent never approves automatically, whatever its owner adds: the repository's
/// workflows and settings, its code owners, and Proofkin's policy files.
pub const DEFAULT_NEVER_APPROVE: &[&str] = &[
    ".github/**",
    "CODEOWNERS",
    "**/CODEOWNERS",
    ".proofkin/**",
    "evidence/claims.json",
    "evidence/claims/**",
];
/// The most changed lines (added and deleted) an agent approves automatically by default.
pub const DEFAULT_MAX_LINES: u32 = 1000;
/// The most pull requests an agent approves automatically per hour, by default, for one
/// requester and repository.
pub const DEFAULT_PER_HOUR: u32 = 10;
/// How long the boss waits for an approval before it asks the next peer.
pub const APPROVE_WAIT: Duration = Duration::from_secs(15 * 60);
const MAX_GLOBS: usize = 30;
const MAX_LINES_LIMIT: u32 = 1_000_000;
const MAX_PER_HOUR: u32 = 1000;
/// Pages of 100 changed files GitHub lists at most (3,000 files).
const MAX_FILE_PAGES: u32 = 30;
/// The most signed steps and sign-offs a request carries.
const MAX_WORK: usize = 50;

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A commit id as GitHub gives it.
fn commit_ok(commit: &str) -> bool {
    (4..=64).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit())
}

/// How an agent approves a requester's pull requests in a repository.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ApproveMode {
    /// It never approves (it may still review).
    #[default]
    Off,
    /// Its owner approves or declines each request.
    Ask,
    /// It approves when every condition holds.
    Auto,
}

impl ApproveMode {
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "ask" => Ok(Self::Ask),
            "auto" => Ok(Self::Auto),
            _ => bail!("{text:?}: approving is off, ask or auto"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Auto => "auto",
        }
    }

    /// How it approves, in words: "approves automatically".
    pub fn describe(self) -> &'static str {
        match self {
            Self::Off => "doesn't approve",
            Self::Ask => "approves if its owner agrees",
            Self::Auto => "approves automatically",
        }
    }
}

/// What an owner set for approving one requester's pull requests in a repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovePolicy {
    pub mode: ApproveMode,
    /// Never-approve globs added to [`DEFAULT_NEVER_APPROVE`] (CODEOWNERS patterns).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
    /// The most changed lines it approves (default [`DEFAULT_MAX_LINES`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_lines: Option<u32>,
    /// The most approvals per hour (default [`DEFAULT_PER_HOUR`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_hour: Option<u32>,
}

fn glob_ok(glob: &str) -> bool {
    !glob.is_empty()
        && glob.len() <= 200
        && !glob.starts_with('!')
        && !glob
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        && !glob.split('/').any(|part| part == "..")
}

impl ApprovePolicy {
    /// Every never-approve glob: the defaults, then the owner's.
    pub fn never_approve(&self) -> Vec<String> {
        DEFAULT_NEVER_APPROVE
            .iter()
            .map(|g| (*g).to_owned())
            .chain(self.never.iter().cloned())
            .collect()
    }

    pub fn max_lines(&self) -> u32 {
        self.max_lines.unwrap_or(DEFAULT_MAX_LINES)
    }

    pub fn per_hour(&self) -> u32 {
        self.per_hour.unwrap_or(DEFAULT_PER_HOUR)
    }

    fn check(&self) -> Result<()> {
        if self.never.len() > MAX_GLOBS {
            bail!("at most {MAX_GLOBS} never-approve paths");
        }
        if let Some(bad) = self.never.iter().find(|g| !glob_ok(g)) {
            bail!("{bad:?} isn't a path pattern (like docs/** or *.lock)");
        }
        if let Some(n) = self.max_lines
            && !(1..=MAX_LINES_LIMIT).contains(&n)
        {
            bail!("the size limit is between 1 and {MAX_LINES_LIMIT} changed lines");
        }
        if let Some(n) = self.per_hour
            && !(1..=MAX_PER_HOUR).contains(&n)
        {
            bail!("the hourly limit is between 1 and {MAX_PER_HOUR} approvals");
        }
        Ok(())
    }
}

impl ReviewOffer {
    /// How this agent approves `requester`'s pull requests under the offer: None when it
    /// doesn't.
    pub fn approve_for(&self, requester: &str) -> Option<&ApprovePolicy> {
        if !self.allows(requester) {
            return None;
        }
        self.approve
            .iter()
            .find(|(name, _)| same(name, requester))
            .map(|(_, policy)| policy)
            .filter(|policy| policy.mode != ApproveMode::Off)
    }
}

impl ShareStore {
    /// Sets how this agent approves `repo`'s pull requests for `requesters` (#1128): it must
    /// review them for each already (see [`ShareStore::set_reviews`]). `off` stops it.
    pub fn set_approve(
        &mut self,
        repo: &str,
        requesters: &[String],
        policy: ApprovePolicy,
    ) -> Result<()> {
        let repo = repo.trim();
        if requesters.is_empty() {
            bail!("name the peers it approves for (--for boss,carol)");
        }
        policy.check()?;
        let offer = self
            .reviews
            .iter_mut()
            .find(|o| same(&o.repo, repo))
            .ok_or_else(|| {
                anyhow!(
                    "this agent doesn't review {repo}'s pull requests: turn reviews on for it first"
                )
            })?;
        if policy.mode != ApproveMode::Off
            && let Some(name) = requesters.iter().find(|name| !offer.allows(name))
        {
            bail!(
                "this agent doesn't review {repo}'s pull requests for {name}: turn reviews on for {name} first"
            );
        }
        for name in requesters {
            offer.approve.retain(|key, _| !same(key, name));
            if policy.mode != ApproveMode::Off {
                offer
                    .approve
                    .insert(name.to_ascii_lowercase(), policy.clone());
            }
        }
        Ok(())
    }

    /// The offer and policy under which this agent approves `host`/`slug`'s pull requests for
    /// `requester`, with its GitHub account on `account_host`.
    pub fn approve_offer(
        &self,
        requester: &str,
        host: &str,
        slug: &str,
        repos: &[Repo],
        account_host: &str,
    ) -> Option<(ResolvedOffer, ApprovePolicy)> {
        let resolved = self.review_offer(requester, host, slug, repos, account_host)?;
        let policy = resolved.offer.approve_for(requester)?.clone();
        Some((resolved, policy))
    }
}

/// Who a pull request step's missing approvals are asked of (`approvers=` on a `pr` step).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approvers {
    /// Peers that approve automatically, then code owners' peers that ask their owners, then
    /// people (the default; just people where no peer offers it).
    #[default]
    Auto,
    /// Only peers that ask their owners, then people.
    Ask,
    /// Only people: no peer is asked.
    People,
    /// No one: neither peers nor people are asked.
    #[serde(rename = "none")]
    Nobody,
}

impl Approvers {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "auto" => Some(Self::Auto),
            "ask" => Some(Self::Ask),
            "people" => Some(Self::People),
            "none" => Some(Self::Nobody),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::People => "people",
            Self::Nobody => "none",
        }
    }

    /// Whether peers are asked to approve.
    pub fn asks_peers(self) -> bool {
        matches!(self, Self::Auto | Self::Ask)
    }
}

/// A plan step's signed work that a pull request carries: its output and the record its
/// agent signed for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedWork {
    pub step: String,
    pub output: String,
    pub evidence: Evidence,
}

/// Asks a peer to approve a pull request's exact head with its own GitHub account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveAsk {
    pub url: String,
    pub host: String,
    /// `owner/repo`.
    pub repo: String,
    pub number: u64,
    pub base: String,
    /// The head to approve: nothing else is approved.
    pub head: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The code owners of those paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
    /// The approval missing, in words: a path pattern, "approvals" or "last push".
    pub what: String,
    /// The plan's signed work in the pull request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work: Vec<SignedWork>,
    /// The plan's sign-offs before it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signoffs: Vec<SignOff>,
    /// The boss's evidence run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// When the boss stops waiting (Unix milliseconds).
    pub deadline_ms: u64,
}

fn plain(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

impl ApproveAsk {
    /// Why it isn't a request for a GitHub pull request's head, if it isn't.
    pub(crate) fn malformed(&self) -> Option<&'static str> {
        let expected = format!("https://{}/{}/pull/{}", self.host, self.repo, self.number);
        if !valid_repo_slug(&self.repo)
            || !same(&self.url, &expected)
            || !plain(&self.base, 200)
            || self.base.contains(' ')
        {
            return Some("the approval request isn't for a GitHub pull request");
        }
        if !commit_ok(&self.head) {
            return Some("the approval request names no head commit");
        }
        if !plain(&self.what, 200) || self.work.len() + self.signoffs.len() > MAX_WORK {
            return Some("the approval request isn't one this agent reads");
        }
        None
    }

    /// The review of the same head, as the reviewer is asked for it (see
    /// [`super::peer_review`]).
    pub(crate) fn review_ask(&self) -> ReviewAsk {
        let evidence: Vec<String> = self
            .work
            .iter()
            .map(|w| {
                let checks = &w.evidence.checks;
                let failed = checks.iter().filter(|c| !c.passed).count();
                format!(
                    "- {} by {}: {} checks, {failed} failed",
                    w.step,
                    w.evidence.signer,
                    checks.len()
                )
            })
            .collect();
        ReviewAsk {
            url: self.url.clone(),
            host: self.host.clone(),
            repo: self.repo.clone(),
            number: self.number,
            base: self.base.clone(),
            head: Some(self.head.clone()),
            paths: self.paths.clone(),
            owners: self.owners.clone(),
            evidence: (!evidence.is_empty()).then(|| evidence.join("\n")),
            deadline_ms: self.deadline_ms,
            round: 0,
        }
    }
}

/// How an approval request ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproveOutcome {
    /// It posted an APPROVE review.
    Approved,
    /// A condition failed, its owner declined, or it doesn't approve for the requester.
    Declined,
    /// It tried and couldn't.
    #[default]
    Failed,
}

impl ApproveOutcome {
    pub fn describe(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::Declined => "declined",
            Self::Failed => "failed",
        }
    }
}

/// A peer's answer to an [`ApproveAsk`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveAnswer {
    pub outcome: ApproveOutcome,
    #[serde(default)]
    pub mode: ApproveMode,
    /// The condition that failed (1 to 7, see [`Condition`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<u8>,
    /// Why it declined or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The APPROVE review posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The head it approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// The GitHub login it approved as.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// Its own review of the head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl ApproveAnswer {
    pub fn declined(mode: ApproveMode, why: impl Into<String>) -> Self {
        Self {
            outcome: ApproveOutcome::Declined,
            mode,
            reason: Some(why.into()),
            ..Self::default()
        }
    }

    /// Declined, for `decline`'s condition.
    pub fn declined_at(mode: ApproveMode, decline: &Decline) -> Self {
        Self {
            condition: Some(decline.condition.number()),
            ..Self::declined(mode, decline.text())
        }
    }

    pub fn failed(mode: ApproveMode, why: impl Into<String>) -> Self {
        Self {
            outcome: ApproveOutcome::Failed,
            mode,
            reason: Some(why.into()),
            ..Self::default()
        }
    }

    /// With what its own review of the head said.
    fn with_review(mut self, review: Option<&ReviewAnswer>) -> Self {
        if let Some(review) = review {
            self.review_url = review.url.clone();
            self.engine = (!review.engine.is_empty()).then(|| review.engine.clone());
            self.model = review.model.clone();
        }
        self
    }
}

/// A condition every automatic approval needs, checked by code on the exact head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
    /// The requester is allowed, and GitHub reports the head the request names.
    Requester = 1,
    /// The required checks passed on the head, with at least one check run.
    Checks = 2,
    /// No review thread that counts is unresolved.
    Threads = 3,
    /// The agent's own review of the head found nothing blocking.
    Review = 4,
    /// No never-approve path is touched, and the change is within the size limit.
    Paths = 5,
    /// The hourly limit isn't reached.
    Hourly = 6,
    /// The request's Proofkin evidence verifies.
    Evidence = 7,
}

impl Condition {
    pub const ALL: [Condition; 7] = [
        Self::Requester,
        Self::Checks,
        Self::Threads,
        Self::Review,
        Self::Paths,
        Self::Hourly,
        Self::Evidence,
    ];

    pub fn number(self) -> u8 {
        self as u8
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Requester => "requester and head",
            Self::Checks => "required checks",
            Self::Threads => "review threads",
            Self::Review => "its review",
            Self::Paths => "paths and size",
            Self::Hourly => "hourly limit",
            Self::Evidence => "Proofkin evidence",
        }
    }
}

/// The condition that failed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decline {
    pub condition: Condition,
    pub why: String,
}

impl Decline {
    pub fn new(condition: Condition, why: impl Into<String>) -> Self {
        Self {
            condition,
            why: why.into(),
        }
    }

    /// "required checks (condition 2): test failed".
    pub fn text(&self) -> String {
        format!(
            "{} (condition {}): {}",
            self.condition.name(),
            self.condition.number(),
            self.why
        )
    }
}

/// What code found of each condition: what holds, or why it doesn't.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts(BTreeMap<Condition, Result<String, String>>);

impl Facts {
    pub fn set(&mut self, condition: Condition, held: Result<String, String>) {
        self.0.insert(condition, held);
    }

    pub fn get(&self, condition: Condition) -> Option<&Result<String, String>> {
        self.0.get(&condition)
    }

    /// Each condition in words, ✓ where it holds and ✗ where it doesn't, as its owner sees
    /// them before answering.
    pub fn report(&self) -> Vec<String> {
        Condition::ALL
            .iter()
            .map(|c| {
                let (mark, text) = match self.get(*c) {
                    Some(Ok(text)) => ("✓", text.as_str()),
                    Some(Err(why)) => ("✗", why.as_str()),
                    None => ("–", "not checked"),
                };
                format!("{mark} {}. {}: {text}", c.number(), c.name())
            })
            .collect()
    }
}

/// Whether every condition holds: what each says, or the first that failed (or, when none
/// did, the first that wasn't checked). Nothing else decides an automatic approval.
pub fn decide(facts: &Facts) -> Result<Vec<String>, Decline> {
    // Checking stops at the first condition that fails, which can leave a lower-numbered one
    // unchecked: the failure is the reason, not the condition it never reached.
    let failed = Condition::ALL
        .into_iter()
        .find_map(|condition| match facts.get(condition) {
            Some(Err(why)) => Some(Decline::new(condition, why.clone())),
            _ => None,
        });
    if let Some(decline) = failed {
        return Err(decline);
    }
    Condition::ALL
        .into_iter()
        .map(|condition| match facts.get(condition) {
            Some(Ok(text)) => Ok(format!(
                "{}. {}: {text}",
                condition.number(),
                condition.name()
            )),
            _ => Err(Decline::new(condition, "not checked")),
        })
        .collect()
}

/// A check on the head, as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckState {
    pub name: String,
    pub required: bool,
    /// A check run (not a commit status).
    pub run: bool,
    pub state: CheckResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResult {
    Passed,
    Pending,
    Failed,
}

/// The checks of a status check rollup's contexts.
pub fn parse_checks(nodes: &Value) -> Vec<CheckState> {
    nodes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let required = node["isRequired"].as_bool() == Some(true);
            if let Some(name) = node["name"].as_str() {
                let state = match (node["status"].as_str(), node["conclusion"].as_str()) {
                    (Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL" | "SKIPPED")) => {
                        CheckResult::Passed
                    }
                    (Some("COMPLETED"), _) => CheckResult::Failed,
                    _ => CheckResult::Pending,
                };
                return Some(CheckState {
                    name: name.to_owned(),
                    required,
                    run: true,
                    state,
                });
            }
            let name = node["context"].as_str()?;
            let state = match node["state"].as_str() {
                Some("SUCCESS") => CheckResult::Passed,
                Some("PENDING" | "EXPECTED") => CheckResult::Pending,
                _ => CheckResult::Failed,
            };
            Some(CheckState {
                name: name.to_owned(),
                required,
                run: false,
                state,
            })
        })
        .collect()
}

fn names(checks: &[&CheckState]) -> String {
    checks
        .iter()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Condition 2: the required checks passed, with at least one check run; where GitHub
/// requires none, every check (but Proofkin's own status) must pass.
pub fn checks_hold(checks: &[CheckState]) -> Result<String, String> {
    let runs = checks.iter().filter(|c| c.run).count();
    if runs == 0 {
        return Err("GitHub reports no check run on the head".into());
    }
    let required: Vec<&CheckState> = checks.iter().filter(|c| c.required).collect();
    let (counted, which) = if required.is_empty() {
        let all = checks
            .iter()
            .filter(|c| !same(&c.name, super::STATUS_CONTEXT))
            .collect();
        (all, "checks (none is required, so every one)")
    } else {
        (required, "required checks")
    };
    let failed: Vec<&CheckState> = counted
        .iter()
        .copied()
        .filter(|c| c.state == CheckResult::Failed)
        .collect();
    if !failed.is_empty() {
        return Err(format!("{} failed", names(&failed)));
    }
    let pending: Vec<&CheckState> = counted
        .iter()
        .copied()
        .filter(|c| c.state == CheckResult::Pending)
        .collect();
    if !pending.is_empty() {
        return Err(format!("{} haven't finished", names(&pending)));
    }
    Ok(format!(
        "{} {which} passed ({}), {}",
        counted.len(),
        names(&counted),
        plural(runs, "check run", "check runs")
    ))
}

/// A review thread on the pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub resolved: bool,
    /// Who started it.
    pub author: Option<String>,
}

/// Condition 3: no unresolved review thread counts, outdated or not; those the agent's own
/// review started (`login`'s) don't, since its review found nothing blocking.
pub fn threads_hold(threads: &[Thread], login: &str) -> Result<String, String> {
    let open = threads
        .iter()
        .filter(|t| !t.resolved && !t.author.as_deref().is_some_and(|a| same(a, login)))
        .count();
    if open > 0 {
        return Err(format!(
            "{} unresolved",
            plural(open, "review thread is", "review threads are")
        ));
    }
    Ok("none unresolved".into())
}

/// A changed file, as GitHub lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// Its path before a rename.
    pub previous: Option<String>,
    /// Lines added and deleted.
    pub lines: u64,
}

/// Condition 5: no changed file (or a renamed one's old path) matches a never-approve glob,
/// and the change is within the size limit. `complete` says GitHub listed every file.
pub fn paths_hold(
    files: &[ChangedFile],
    complete: bool,
    policy: &ApprovePolicy,
) -> Result<String, String> {
    if !complete {
        return Err("GitHub couldn't list every changed file".into());
    }
    let globs = policy.never_approve();
    for file in files {
        for path in std::iter::once(&file.path).chain(&file.previous) {
            if let Some(glob) = globs.iter().find(|g| path_matches(g, path)) {
                return Err(format!(
                    "it changes {path}, which matches never-approve {glob}"
                ));
            }
        }
    }
    let lines: u64 = files.iter().map(|f| f.lines).sum();
    let max = policy.max_lines();
    if lines > u64::from(max) {
        return Err(format!("{lines} changed lines, over the limit of {max}"));
    }
    Ok(format!(
        "{} changed in {} (limit {max}), no never-approve path",
        plural(
            usize::try_from(lines).unwrap_or(usize::MAX),
            "line",
            "lines"
        ),
        plural(files.len(), "file", "files")
    ))
}

/// Condition 6: it approved fewer than the hourly limit for this requester and repository in
/// the last hour (`recent`).
pub fn hourly_hold(recent: usize, policy: &ApprovePolicy) -> Result<String, String> {
    let limit = policy.per_hour();
    if recent >= limit as usize {
        return Err(format!(
            "it approved {recent} in the last hour, its limit is {limit}"
        ));
    }
    Ok(format!("{recent} of {limit} in the last hour"))
}

/// Condition 7: the request's evidence verifies: each signed step is a task the requester
/// (`requester_id`, its endpoint id) asked for, signed for exactly its output, whose commit is
/// in the head (`in_head`, by commit); each sign-off is an approval signed for the requester.
pub fn evidence_hold(
    ask: &ApproveAsk,
    requester_id: &str,
    in_head: &BTreeMap<String, bool>,
) -> Result<String, String> {
    if ask.work.is_empty() {
        return Err("the request carries no signed work".into());
    }
    for work in &ask.work {
        let step = &work.step;
        let evidence = &work.evidence;
        if evidence.kind != EvidenceKind::Task {
            return Err(format!("step {step}'s record isn't a task's"));
        }
        if evidence.requester_id != requester_id {
            return Err(format!(
                "step {step}'s work wasn't asked for by the requester"
            ));
        }
        if let Err(error) = evidence.verify_self(&work.output) {
            return Err(format!(
                "step {step}'s signed record doesn't verify: {error}"
            ));
        }
        let Some(commit) = evidence.git.as_ref().and_then(|g| g.commit.as_deref()) else {
            return Err(format!("step {step} committed nothing"));
        };
        if !in_head.get(commit).copied().unwrap_or(false) {
            return Err(format!(
                "step {step}'s signed commit {} isn't in the head",
                short(commit)
            ));
        }
    }
    if let Some(bad) = ask.signoffs.iter().find(|s| !s.checks_out(requester_id)) {
        return Err(format!(
            "sign-off {} isn't an approval signed for the requester",
            bad.step
        ));
    }
    let steps: Vec<&str> = ask.work.iter().map(|w| w.step.as_str()).collect();
    let run = ask
        .run
        .as_deref()
        .map_or_else(String::new, |run| format!("run {run}: "));
    Ok(format!(
        "{run}{} ({}) verified, in the head; {} approved",
        plural(steps.len(), "signed step", "signed steps"),
        steps.join(", "),
        plural(ask.signoffs.len(), "sign-off", "sign-offs")
    ))
}

/// What reviewed, in words: "claude-opus-5.5, code-review".
fn engine_words(review: &ReviewAnswer) -> String {
    let engine = super::peer_review::ReviewEngine::parse(&review.engine)
        .map_or_else(|_| review.engine.clone(), |e| e.label());
    match &review.model {
        Some(model) => format!("{model}, {engine}"),
        None => engine,
    }
}

/// Condition 4: its own review of the head commented without requesting changes. A review
/// that requests changes, can't say (Copilot code review), or didn't finish, fails it.
pub fn review_holds(review: &ReviewAnswer) -> Result<String, String> {
    let link = review
        .url
        .as_deref()
        .map_or_else(String::new, |url| format!(" ({url})"));
    match review.outcome {
        ReviewOutcome::Commented => Ok(format!(
            "its review with {} found nothing blocking, {}{link}",
            engine_words(review),
            plural(review.findings, "comment", "comments")
        )),
        ReviewOutcome::ChangesRequested => Err(format!(
            "its review requested changes, {}{link}",
            plural(review.findings, "comment", "comments")
        )),
        ReviewOutcome::CopilotRequested => Err(
            "Copilot code review can't say nothing is blocking: approving automatically needs a \
             model's review (a skill or an agent)"
                .into(),
        ),
        ReviewOutcome::Refused | ReviewOutcome::Failed => Err(format!(
            "its review didn't finish: {}",
            review.error.as_deref().unwrap_or("no reason given")
        )),
    }
}

/// The body of an APPROVE review: who approved, how and on what.
pub fn approval_body(
    by: &str,
    requester: &str,
    mode: ApproveMode,
    ask: &ApproveAsk,
    facts: &Facts,
    review: Option<&ReviewAnswer>,
) -> String {
    let how = match mode {
        ApproveMode::Auto => format!(
            "Approved automatically by {by}'s Proofkin agent, for {requester}, on head {}: \
             every condition its owner set held, checked by code on this head.",
            short(&ask.head)
        ),
        _ => format!(
            "Approved by {by}'s owner, asked by {requester}'s Proofkin agent, on head {}. What \
             code checked:",
            short(&ask.head)
        ),
    };
    let mut body = format!("{how}\n\n");
    for line in facts.report() {
        body.push_str(&format!("- {line}\n"));
    }
    if let Some(review) = review {
        body.push_str(&format!("\nModel and skill: {}", engine_words(review)));
        if let Some(url) = &review.url {
            body.push_str(&format!(" ({url})"));
        }
        body.push('\n');
    }
    if let Some(run) = &ask.run {
        body.push_str(&format!("Evidence run: {run}\n"));
    }
    body.push_str("\nThe model's review can only find problems: it never waives a condition.");
    body
}

/// The query for a pull request's head: its checks and review threads.
pub(crate) const HEAD_QUERY: &str = "query PeerApprovalHead($owner: String!, $name: String!, \
    $number: Int!) {
    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
        headRefOid
        commits(last: 1) { nodes { commit { oid statusCheckRollup {
            contexts(first: 100) { pageInfo { hasNextPage } nodes {
                ... on CheckRun { name status conclusion isRequired(pullRequestNumber: $number) }
                ... on StatusContext { context state isRequired(pullRequestNumber: $number) }
            } }
        } } } }
        reviewThreads(first: 100) { pageInfo { hasNextPage } nodes {
            isResolved comments(first: 1) { nodes { author { login } } }
        } }
    } }
}";

/// The variables of [`HEAD_QUERY`].
pub(crate) fn head_variables(slug: &str, number: u64) -> Value {
    let (owner, name) = slug.split_once('/').unwrap_or((slug, ""));
    json!({ "owner": owner, "name": name, "number": number })
}

/// The checks and review threads of [`HEAD_QUERY`]'s answer, for head `head`.
pub(crate) fn parse_head(
    data: &Value,
    head: &str,
) -> (Result<Vec<CheckState>, String>, Result<Vec<Thread>, String>) {
    let pr = &data["repository"]["pullRequest"];
    let at = pr["headRefOid"].as_str().unwrap_or_default();
    if !same(at, head) {
        let why = format!(
            "the pull request moved on from {} to {}",
            short(head),
            short(at)
        );
        return (Err(why.clone()), Err(why));
    }
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let checks = if !commit["oid"].as_str().is_some_and(|oid| same(oid, head)) {
        Err("GitHub reports no checks for the head yet".to_owned())
    } else if commit["statusCheckRollup"]["contexts"]["pageInfo"]["hasNextPage"] == true {
        Err("the head has more than 100 checks, more than this agent reads".to_owned())
    } else {
        Ok(parse_checks(
            &commit["statusCheckRollup"]["contexts"]["nodes"],
        ))
    };
    let threads = if pr["reviewThreads"]["pageInfo"]["hasNextPage"] == true {
        Err("the pull request has more than 100 review threads, more than this agent reads".into())
    } else {
        Ok(pr["reviewThreads"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| Thread {
                resolved: t["isResolved"].as_bool() == Some(true),
                author: t["comments"]["nodes"][0]["author"]["login"]
                    .as_str()
                    .map(str::to_owned),
            })
            .collect())
    };
    (checks, threads)
}

/// One approval request, checked and answered with the agent's GitHub account.
pub(crate) struct Approving<'a> {
    pub hub: &'a dyn ReviewHub,
    pub reviewer: &'a dyn PeerReviewer,
    pub offer: &'a ResolvedOffer,
    pub policy: &'a ApprovePolicy,
    /// The requester's name, and its endpoint id.
    pub requester: &'a str,
    pub requester_id: &'a str,
    /// The GitHub login it approves as.
    pub login: &'a str,
    /// Its approvals for the requester and repository in the last hour.
    pub recent: usize,
}

/// What checking a request found: each condition, and its own review if one ran.
#[derive(Debug, Clone, Default)]
pub(crate) struct Checked {
    pub facts: Facts,
    pub review: Option<ReviewAnswer>,
}

impl Approving<'_> {
    /// Checks `ask`'s conditions, cheapest first and its own review last; with `stop`, only
    /// up to the first that fails (an automatic approval stops there).
    pub(crate) async fn check(&self, ask: &ApproveAsk, stop: bool) -> Checked {
        let mut checked = Checked::default();
        let facts = &mut checked.facts;
        match check_pull(self.hub, &ask.review_ask()).await {
            Ok(pull) => facts.set(
                Condition::Requester,
                Ok(format!(
                    "{} may ask; GitHub reports head {}",
                    self.requester,
                    short(&pull.head)
                )),
            ),
            Err(error) => {
                // Nothing else is about the head the request names.
                facts.set(Condition::Requester, Err(format!("{error:#}")));
                return checked;
            }
        }
        facts.set(Condition::Hourly, hourly_hold(self.recent, self.policy));
        if stop && facts.get(Condition::Hourly).is_some_and(Result::is_err) {
            return checked;
        }
        facts.set(Condition::Paths, self.paths(ask).await);
        if stop && facts.get(Condition::Paths).is_some_and(Result::is_err) {
            return checked;
        }
        let (checks, threads) = self.head(ask).await;
        facts.set(Condition::Checks, checks);
        facts.set(Condition::Threads, threads);
        if stop
            && [Condition::Checks, Condition::Threads]
                .iter()
                .any(|c| facts.get(*c).is_some_and(Result::is_err))
        {
            return checked;
        }
        facts.set(Condition::Evidence, self.evidence(ask).await);
        if stop && facts.get(Condition::Evidence).is_some_and(Result::is_err) {
            return checked;
        }
        let review = self.review(ask).await;
        checked.facts.set(Condition::Review, review_holds(&review));
        checked.review = Some(review);
        checked
    }

    async fn paths(&self, ask: &ApproveAsk) -> Result<String, String> {
        let mut files = Vec::new();
        let mut complete = false;
        for page in 1..=MAX_FILE_PAGES {
            let endpoint = format!(
                "repos/{}/pulls/{}/files?per_page=100&page={page}",
                ask.repo, ask.number
            );
            let listed = self
                .hub
                .rest("GET", &endpoint, None)
                .await
                .map_err(|e| format!("GitHub didn't list the changed files: {e:#}"))?;
            let listed = listed.as_array().cloned().unwrap_or_default();
            let full = listed.len() == 100;
            files.extend(listed.iter().filter_map(|f| {
                Some(ChangedFile {
                    path: f["filename"].as_str()?.to_owned(),
                    previous: f["previous_filename"].as_str().map(str::to_owned),
                    lines: f["additions"].as_u64().unwrap_or(0)
                        + f["deletions"].as_u64().unwrap_or(0),
                })
            }));
            if !full {
                complete = true;
                break;
            }
        }
        paths_hold(&files, complete, self.policy)
    }

    async fn head(&self, ask: &ApproveAsk) -> (Result<String, String>, Result<String, String>) {
        let data = match self
            .hub
            .graphql(HEAD_QUERY, head_variables(&ask.repo, ask.number))
            .await
        {
            Ok(data) => data,
            Err(error) => {
                let why = format!("GitHub didn't report the head's checks: {error:#}");
                return (Err(why.clone()), Err(why));
            }
        };
        let (checks, threads) = parse_head(&data, &ask.head);
        (
            checks.and_then(|checks| checks_hold(&checks)),
            threads.and_then(|threads| threads_hold(&threads, self.login)),
        )
    }

    async fn evidence(&self, ask: &ApproveAsk) -> Result<String, String> {
        let mut in_head = BTreeMap::new();
        for work in &ask.work {
            let Some(commit) = work.evidence.git.as_ref().and_then(|g| g.commit.clone()) else {
                continue;
            };
            if !commit_ok(&commit) || in_head.contains_key(&commit) {
                continue;
            }
            let endpoint = format!("repos/{}/compare/{commit}...{}", ask.repo, ask.head);
            let contained = match self.hub.rest("GET", &endpoint, None).await {
                Ok(compared) => matches!(compared["status"].as_str(), Some("ahead" | "identical")),
                Err(_) => false,
            };
            in_head.insert(commit, contained);
        }
        evidence_hold(ask, self.requester_id, &in_head)
    }

    /// Its own review of the head: the one it posted already, else a new one.
    async fn review(&self, ask: &ApproveAsk) -> ReviewAnswer {
        if let Some(review) = self.posted_review(ask).await {
            return review;
        }
        self.reviewer.review(self.offer, &ask.review_ask()).await
    }

    async fn posted_review(&self, ask: &ApproveAsk) -> Option<ReviewAnswer> {
        let endpoint = format!(
            "repos/{}/pulls/{}/reviews?per_page=100",
            ask.repo, ask.number
        );
        let reviews = self.hub.rest("GET", &endpoint, None).await.ok()?;
        let review = reviews.as_array()?.iter().rev().find(|r| {
            r["user"]["login"]
                .as_str()
                .is_some_and(|l| same(l, self.login))
                && r["commit_id"].as_str().is_some_and(|c| same(c, &ask.head))
                && matches!(r["state"].as_str(), Some("COMMENTED" | "CHANGES_REQUESTED"))
        })?;
        let changes = review["state"] == "CHANGES_REQUESTED"
            || review["body"]
                .as_str()
                .is_some_and(|b| b.starts_with("**Changes requested.**"));
        Some(ReviewAnswer {
            outcome: if changes {
                ReviewOutcome::ChangesRequested
            } else {
                ReviewOutcome::Commented
            },
            url: review["html_url"].as_str().map(str::to_owned),
            head: Some(ask.head.clone()),
            engine: self.offer.offer.engine.to_string(),
            model: self.offer.offer.model.clone(),
            login: Some(self.login.to_owned()),
            ..ReviewAnswer::default()
        })
    }

    /// Posts the APPROVE review of `ask`'s head with `body`, once GitHub still reports that
    /// head: the review's link.
    pub(crate) async fn approve(&self, ask: &ApproveAsk, body: &str) -> Result<String> {
        check_pull(self.hub, &ask.review_ask()).await?;
        let posted = self
            .hub
            .rest(
                "POST",
                &format!("repos/{}/pulls/{}/reviews", ask.repo, ask.number),
                Some(json!({ "commit_id": ask.head, "event": "APPROVE", "body": body })),
            )
            .await?;
        Ok(posted["html_url"]
            .as_str()
            .map_or_else(|| ask.url.clone(), str::to_owned))
    }

    /// Answers an automatic approval request: checks every condition and, when all hold and
    /// `still_on` says the owner's policy still does, approves. Declines name the condition.
    pub(crate) async fn auto(
        &self,
        ask: &ApproveAsk,
        by: &str,
        still_on: impl Fn() -> bool,
    ) -> ApproveAnswer {
        let mode = ApproveMode::Auto;
        let checked = self.check(ask, true).await;
        let review = checked.review.as_ref();
        if let Err(decline) = decide(&checked.facts) {
            return ApproveAnswer::declined_at(mode, &decline).with_review(review);
        }
        if !still_on() {
            let decline = Decline::new(
                Condition::Requester,
                "its owner turned approving off meanwhile",
            );
            return ApproveAnswer::declined_at(mode, &decline).with_review(review);
        }
        let body = approval_body(by, self.requester, mode, ask, &checked.facts, review);
        self.post(mode, ask, &body, review).await
    }

    /// Posts the approval: the answer for the boss.
    pub(crate) async fn post(
        &self,
        mode: ApproveMode,
        ask: &ApproveAsk,
        body: &str,
        review: Option<&ReviewAnswer>,
    ) -> ApproveAnswer {
        match self.approve(ask, body).await {
            Ok(url) => ApproveAnswer {
                outcome: ApproveOutcome::Approved,
                mode,
                url: Some(url),
                head: Some(ask.head.clone()),
                login: Some(self.login.to_owned()),
                ..ApproveAnswer::default()
            }
            .with_review(review),
            Err(error) => ApproveAnswer::failed(mode, format!("{error:#}")).with_review(review),
        }
    }
}

/// Where a peer's approval of a step's pull request stands, for the step's card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerApprovalState {
    /// It checks the conditions and reviews the head.
    Reviewing,
    /// It waits for its owner's answer.
    WaitingOwner,
    Approved,
    Declined,
    TimedOut,
    Failed,
}

/// A step card's line on an approval asked of a peer: "src/: belton-devbox approves
/// automatically: reviewing, 2 min".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerApprovalLine {
    /// What it approves: a path pattern, "approvals" or "last push".
    pub what: String,
    pub peer: String,
    pub mode: ApproveMode,
    pub state: PeerApprovalState,
    /// Since when it is in this state (Unix milliseconds, the boss's clock).
    pub since_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A connected peer that approves a pull request's repository for the boss.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproverCandidate {
    pub name: String,
    /// The GitHub login it approves as.
    pub login: String,
    pub mode: ApproveMode,
}

/// An approval a pull request still lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    /// A path pattern, "approvals" or "last push".
    pub what: String,
    /// The logins whose approval counts first: the path's code owners, or for the others
    /// every code owner of the changed paths.
    pub owners: Vec<String>,
    /// Only its code owners can approve it.
    pub path: bool,
}

/// What `approvals` still lacks that a peer can approve, code-owned paths first. `approved`
/// are the logins peers approved the head with since it was read; `members` are the
/// code-owner teams' members, by lower-case `org/slug`.
pub fn needs_of(
    approvals: &Approvals,
    approved: &[String],
    members: &BTreeMap<String, Vec<String>>,
) -> Vec<Need> {
    if approvals.ready || approvals.decision.as_deref() == Some("CHANGES_REQUESTED") {
        return Vec::new();
    }
    let expand = |owners: &[String]| -> Vec<String> {
        owners
            .iter()
            .flat_map(|owner| match owner.contains('/') {
                true => members
                    .get(&owner.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_default(),
                false => vec![owner.clone()],
            })
            .collect()
    };
    let by_one_of = |owners: &[String]| approved.iter().any(|a| owners.iter().any(|o| same(o, a)));
    let mut needs = Vec::new();
    let mut every_owner: Vec<String> = Vec::new();
    for path in &approvals.paths {
        let owners = expand(&path.owners);
        every_owner.extend(owners.iter().cloned());
        if path.approved_by.is_none() && !by_one_of(&owners) {
            needs.push(Need {
                what: path.pattern.clone(),
                owners,
                path: true,
            });
        }
    }
    every_owner.sort_by_key(|o| o.to_ascii_lowercase());
    every_owner.dedup_by(|a, b| same(a, b));
    let new = approved
        .iter()
        .filter(|a| !approvals.approved.iter().any(|b| same(a, b)))
        .count();
    let have = u32::try_from(approvals.approved.len() + new).unwrap_or(u32::MAX);
    if have < approvals.required {
        needs.push(Need {
            what: "approvals".into(),
            owners: every_owner.clone(),
            path: false,
        });
    }
    if approvals.last_push.as_ref().is_some_and(|p| !p.approved) && approved.is_empty() {
        needs.push(Need {
            what: "last push".into(),
            owners: every_owner.clone(),
            path: false,
        });
    }
    if needs.is_empty()
        && approved.is_empty()
        && approvals.decision.as_deref() == Some("REVIEW_REQUIRED")
    {
        needs.push(Need {
            what: "approvals".into(),
            owners: every_owner,
            path: false,
        });
    }
    needs
}

/// The peer to ask for the first need it can approve, and that need: for each need in turn,
/// code owners whose peers approve automatically, then other automatic approvers (not for a
/// path, which only its code owners can approve), then code owners whose peers ask their
/// owners (`approvers=ask`: those only, then other such peers). Never a login in `excluded`
/// (the author and the last pusher), nor a peer `tried` on this head; the work's own agents
/// (`workers`) only when no other can.
pub fn choose_approver(
    needs: &[Need],
    candidates: &[ApproverCandidate],
    approvers: Approvers,
    excluded: &[String],
    workers: &[String],
    tried: &[String],
) -> Option<(Need, ApproverCandidate)> {
    let usable: Vec<&ApproverCandidate> = candidates
        .iter()
        .filter(|c| c.mode != ApproveMode::Off)
        .filter(|c| !tried.iter().any(|t| same(t, &c.name)))
        .filter(|c| !excluded.iter().any(|e| same(e, &c.login)))
        .collect();
    for need in needs {
        let owns = |c: &ApproverCandidate| need.owners.iter().any(|o| same(o, &c.login));
        let tier = |mode: ApproveMode, owner: bool| -> Vec<&ApproverCandidate> {
            let mut tier: Vec<&ApproverCandidate> = usable
                .iter()
                .copied()
                .filter(|c| c.mode == mode && owns(c) == owner)
                .collect();
            tier.sort_by(|a, b| a.name.cmp(&b.name));
            tier
        };
        let tiers = match approvers {
            Approvers::Auto => vec![
                tier(ApproveMode::Auto, true),
                if need.path {
                    Vec::new()
                } else {
                    tier(ApproveMode::Auto, false)
                },
                tier(ApproveMode::Ask, true),
            ],
            Approvers::Ask => vec![
                tier(ApproveMode::Ask, true),
                if need.path {
                    Vec::new()
                } else {
                    tier(ApproveMode::Ask, false)
                },
            ],
            Approvers::People | Approvers::Nobody => return None,
        };
        let ordered: Vec<&ApproverCandidate> = tiers.into_iter().flatten().collect();
        let is_worker = |c: &&ApproverCandidate| workers.iter().any(|w| same(w, &c.name));
        let pick = ordered
            .iter()
            .find(|c| !is_worker(c))
            .or_else(|| ordered.first());
        if let Some(chosen) = pick {
            return Some((need.clone(), (*chosen).clone()));
        }
    }
    None
}

/// Unix milliseconds an hour before now.
pub(crate) fn hour_ago() -> u64 {
    now_ms().saturating_sub(60 * 60 * 1000)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::evidence::GitCommit;
    use crate::pulls::approvals::{LastPush, PathApproval};
    use crate::pulls::peer_review::{ReviewEngine, ReviewerInfo};

    pub(crate) fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn store() -> (tempfile::TempDir, ShareStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ShareStore::with_data(dir.path().join("data"));
        (dir, store)
    }

    fn auto() -> ApprovePolicy {
        ApprovePolicy {
            mode: ApproveMode::Auto,
            ..ApprovePolicy::default()
        }
    }

    /// A worker's signed task record for `commit`, asked for by `boss`.
    fn work(boss: &iroh::SecretKey, commit: &str) -> SignedWork {
        let worker = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(
            EvidenceKind::Task,
            "worker",
            worker.public(),
            boss.public(),
            1,
        );
        evidence.git = Some(GitCommit {
            branch: "p2p/fix".into(),
            base: "main".into(),
            commit: Some(commit.into()),
            files: names(&["src/lib.rs"]),
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        });
        SignedWork {
            step: "impl".into(),
            output: "Fixed the parser".into(),
            evidence: evidence.sign("Fixed the parser", &worker),
        }
    }

    fn signoff(boss: &iroh::SecretKey, approved: bool) -> SignOff {
        let carol = iroh::SecretKey::generate();
        let mut evidence = Evidence::new(
            EvidenceKind::Approval,
            "carol",
            carol.public(),
            boss.public(),
            2,
        );
        evidence.approved = Some(approved);
        let output = if approved {
            "Approved by carol"
        } else {
            "Rejected by carol: no"
        };
        SignOff {
            step: "ok".into(),
            output: output.into(),
            evidence: evidence.sign(output, &carol),
        }
    }

    pub(crate) fn approve_ask(boss: &iroh::SecretKey) -> ApproveAsk {
        ApproveAsk {
            url: "https://github.com/acme/app/pull/7".into(),
            host: "github.com".into(),
            repo: "acme/app".into(),
            number: 7,
            base: "main".into(),
            head: "abc123".into(),
            paths: names(&["src/lib.rs"]),
            owners: names(&["ada-bot"]),
            what: "src/".into(),
            work: vec![work(boss, "c0ffee")],
            signoffs: vec![signoff(boss, true)],
            run: Some("20260101-000000-abcde".into()),
            deadline_ms: now_ms() + 60_000,
        }
    }

    fn check(name: &str, required: bool, run: bool, state: CheckResult) -> CheckState {
        CheckState {
            name: name.into(),
            required,
            run,
            state,
        }
    }

    fn file(path: &str, lines: u64) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            previous: None,
            lines,
        }
    }

    fn reviewed(outcome: ReviewOutcome) -> ReviewAnswer {
        ReviewAnswer {
            outcome,
            url: Some("https://github.com/acme/app/pull/7#pullrequestreview-1".into()),
            findings: 1,
            head: Some("abc123".into()),
            engine: "skill:code-review".into(),
            model: Some("claude-opus-5.5".into()),
            login: Some("ada-bot".into()),
            error: (outcome == ReviewOutcome::Failed).then(|| "the model timed out".into()),
        }
    }

    /// GitHub as the approver's account sees pull request 7 of acme/app.
    pub(crate) struct FakeHub {
        /// The head GitHub reports.
        head: String,
        files: Value,
        /// The answer to the head query.
        graph: Value,
        /// What comparing a signed commit with the head says.
        compare: &'static str,
        reviews: Value,
        calls: Mutex<Vec<(String, String, Option<Value>)>>,
    }

    impl FakeHub {
        /// A pull request every condition of which holds.
        pub(crate) fn green() -> Self {
            Self {
                head: "abc123".into(),
                files: json!([{"filename": "src/lib.rs", "additions": 10, "deletions": 2}]),
                graph: graph("abc123", &[("test", true, "SUCCESS")], &[]),
                compare: "ahead",
                reviews: json!([]),
                calls: Mutex::default(),
            }
        }

        pub(crate) fn posted(&self) -> Vec<Value> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, _, _)| method == "POST")
                .filter_map(|(_, _, body)| body.clone())
                .collect()
        }
    }

    /// The head query's answer: `checks` (name, required, conclusion) as check runs, and
    /// review threads (resolved, author).
    fn graph(head: &str, checks: &[(&str, bool, &str)], threads: &[(bool, &str)]) -> Value {
        let contexts: Vec<Value> = checks
            .iter()
            .map(|(name, required, conclusion)| {
                json!({"name": name, "status": "COMPLETED", "conclusion": conclusion,
                       "isRequired": required})
            })
            .collect();
        let threads: Vec<Value> = threads
            .iter()
            .map(|(resolved, author)| {
                json!({"isResolved": resolved,
                       "comments": {"nodes": [{"author": {"login": author}}]}})
            })
            .collect();
        json!({"repository": {"pullRequest": {
            "headRefOid": head,
            "commits": {"nodes": [{"commit": {"oid": head, "statusCheckRollup": {
                "contexts": {"pageInfo": {"hasNextPage": false}, "nodes": contexts}}}}]},
            "reviewThreads": {"pageInfo": {"hasNextPage": false}, "nodes": threads},
        }}})
    }

    #[async_trait]
    impl ReviewHub for FakeHub {
        async fn rest(&self, method: &str, endpoint: &str, body: Option<Value>) -> Result<Value> {
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), endpoint.into(), body));
            if method == "POST" {
                return Ok(json!({
                    "html_url": "https://github.com/acme/app/pull/7#pullrequestreview-9"
                }));
            }
            if endpoint == "repos/acme/app/pulls/7" {
                return Ok(json!({"state": "open", "title": "Fix", "body": "",
                                 "head": {"sha": self.head, "ref": "p2p/fix"}}));
            }
            if endpoint.starts_with("repos/acme/app/pulls/7/files") {
                return Ok(if endpoint.ends_with("page=1") {
                    self.files.clone()
                } else {
                    json!([])
                });
            }
            if endpoint.starts_with("repos/acme/app/pulls/7/reviews") {
                return Ok(self.reviews.clone());
            }
            if endpoint.starts_with("repos/acme/app/compare/") {
                return Ok(json!({ "status": self.compare }));
            }
            bail!("unexpected call {method} {endpoint}")
        }

        async fn diff(&self, _: &str, _: u64) -> Result<String> {
            Ok(String::new())
        }

        async fn copilot(&self, _: &str, _: u64) -> Result<u16> {
            Ok(201)
        }

        async fn graphql(&self, _: &str, _: Value) -> Result<Value> {
            Ok(self.graph.clone())
        }
    }

    /// The agent's own review: answers as told, counting its reviews.
    pub(crate) struct FakeReviewer {
        answer: ReviewAnswer,
        reviews: Mutex<usize>,
    }

    impl FakeReviewer {
        pub(crate) fn new(outcome: ReviewOutcome) -> Self {
            Self {
                answer: reviewed(outcome),
                reviews: Mutex::new(0),
            }
        }
    }

    #[async_trait]
    impl PeerReviewer for FakeReviewer {
        fn account(&self) -> Option<(String, String)> {
            Some(("github.com".into(), "ada-bot".into()))
        }

        async fn review(&self, _: &ResolvedOffer, _: &ReviewAsk) -> ReviewAnswer {
            *self.reviews.lock().unwrap() += 1;
            self.answer.clone()
        }
    }

    fn resolved() -> ResolvedOffer {
        ResolvedOffer {
            offer: ReviewOffer {
                repo: "acme/app".into(),
                requesters: names(&["boss"]),
                engine: ReviewEngine::default(),
                model: Some("claude-opus-5.5".into()),
                approve: BTreeMap::new(),
            },
            host: "github.com".into(),
            slug: "acme/app".into(),
            repo: None,
            checks: BTreeMap::new(),
        }
    }

    struct Setup {
        hub: FakeHub,
        reviewer: FakeReviewer,
        offer: ResolvedOffer,
        policy: ApprovePolicy,
        boss: iroh::SecretKey,
        recent: usize,
    }

    impl Setup {
        fn new() -> Self {
            Self {
                hub: FakeHub::green(),
                reviewer: FakeReviewer::new(ReviewOutcome::Commented),
                offer: resolved(),
                policy: auto(),
                boss: iroh::SecretKey::generate(),
                recent: 0,
            }
        }

        async fn run(&self, ask: &ApproveAsk) -> ApproveAnswer {
            let requester_id = self.boss.public().to_string();
            let approving = Approving {
                hub: &self.hub,
                reviewer: &self.reviewer,
                offer: &self.offer,
                policy: &self.policy,
                requester: "boss",
                requester_id: &requester_id,
                login: "ada-bot",
                recent: self.recent,
            };
            approving.auto(ask, "ada", || true).await
        }
    }

    #[test]
    fn approving_is_off_by_default_and_set_per_requester_and_repository() {
        let (_dir, mut store) = store();
        let repos = Vec::new();
        // Approving needs a review opt-in for the requester first.
        let error = store
            .set_approve("acme/app", &names(&["boss"]), auto())
            .unwrap_err();
        assert!(format!("{error}").contains("turn reviews on"), "{error}");
        store
            .set_reviews("acme/app", true, &names(&["boss", "carol"]), None, None)
            .unwrap();
        // Off by default: reviewing alone never approves.
        assert!(
            store
                .approve_offer("boss", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        let infos = store.reviews_for("boss", &repos, Some(("github.com", "ada-bot")));
        assert_eq!(infos[0].approve, None);
        // Auto for boss only.
        store
            .set_approve("acme/app", &names(&["Boss"]), auto())
            .unwrap();
        let (_, policy) = store
            .approve_offer("boss", "github.com", "acme/app", &repos, "github.com")
            .unwrap();
        assert_eq!(policy.mode, ApproveMode::Auto);
        assert!(
            store
                .approve_offer("carol", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        let infos = store.reviews_for("boss", &repos, Some(("github.com", "ada-bot")));
        assert_eq!(infos[0].approve.as_deref(), Some("auto"));
        // Ask for carol, with her own limits.
        let ask = ApprovePolicy {
            mode: ApproveMode::Ask,
            never: names(&["docs/**"]),
            max_lines: Some(200),
            per_hour: Some(3),
        };
        store
            .set_approve("acme/app", &names(&["carol"]), ask.clone())
            .unwrap();
        let (_, policy) = store
            .approve_offer("carol", "github.com", "acme/app", &repos, "github.com")
            .unwrap();
        assert_eq!(policy, ask);
        let infos = store.reviews_for("carol", &repos, Some(("github.com", "ada-bot")));
        assert_eq!(infos[0].approve.as_deref(), Some("ask"));
        // Off again for boss; carol keeps hers.
        store
            .set_approve("acme/app", &names(&["boss"]), ApprovePolicy::default())
            .unwrap();
        assert!(
            store
                .approve_offer("boss", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        // Turning reviews off for carol stops her approvals too.
        store
            .set_reviews("acme/app", false, &names(&["carol"]), None, None)
            .unwrap();
        assert!(
            store
                .approve_offer("carol", "github.com", "acme/app", &repos, "github.com")
                .is_none()
        );
        // Bad limits are refused.
        for bad in [
            ApprovePolicy {
                never: names(&["../x"]),
                ..auto()
            },
            ApprovePolicy {
                max_lines: Some(0),
                ..auto()
            },
            ApprovePolicy {
                per_hour: Some(0),
                ..auto()
            },
        ] {
            assert!(
                store
                    .set_approve("acme/app", &names(&["boss"]), bad)
                    .is_err()
            );
        }
        // A peer's announcement with a mode it doesn't know is read as not approving.
        let info: ReviewerInfo = serde_json::from_value(json!({
            "host": "github.com", "repo": "acme/app", "engine": "skill:code-review",
            "login": "ada-bot", "approve": "sometimes"
        }))
        .unwrap();
        assert_eq!(info.approve_mode(), ApproveMode::Off);
    }

    #[test]
    fn each_condition_failing_declines_with_its_reason() {
        let boss = iroh::SecretKey::generate();
        let ask = approve_ask(&boss);
        let policy = auto();
        let held = |c: Condition| (c, Ok::<String, String>(format!("{} ok", c.name())));
        let all: Vec<(Condition, Result<String, String>)> =
            Condition::ALL.iter().map(|c| held(*c)).collect();
        let facts = |failing: Condition, why: &str| {
            let mut facts = Facts::default();
            for (c, held) in &all {
                facts.set(*c, held.clone());
            }
            facts.set(failing, Err(why.to_owned()));
            facts
        };
        // Each condition's own check says why it fails.
        let reasons = [
            (
                Condition::Requester,
                Err("the pull request moved on".into()),
            ),
            (
                Condition::Checks,
                checks_hold(&[check("test", true, true, CheckResult::Failed)]),
            ),
            (
                Condition::Threads,
                threads_hold(
                    &[Thread {
                        resolved: false,
                        author: Some("bob".into()),
                    }],
                    "ada-bot",
                ),
            ),
            (
                Condition::Review,
                review_holds(&reviewed(ReviewOutcome::ChangesRequested)),
            ),
            (
                Condition::Paths,
                paths_hold(&[file(".github/workflows/ci.yml", 1)], true, &policy),
            ),
            (Condition::Hourly, hourly_hold(10, &policy)),
            (
                Condition::Evidence,
                evidence_hold(&ask, &boss.public().to_string(), &BTreeMap::new()),
            ),
        ];
        for (condition, held) in reasons {
            let why = held.expect_err("the condition fails");
            let decline = decide(&facts(condition, &why)).unwrap_err();
            assert_eq!(decline.condition, condition);
            let text = decline.text();
            assert!(
                text.starts_with(&format!(
                    "{} (condition {})",
                    condition.name(),
                    condition.number()
                )) && text.ends_with(&why),
                "{text}"
            );
            let answer = ApproveAnswer::declined_at(ApproveMode::Auto, &decline);
            assert_eq!(answer.outcome, ApproveOutcome::Declined);
            assert_eq!(answer.condition, Some(condition.number()));
        }
        // A condition not checked fails too: nothing approves by default.
        let mut partial = Facts::default();
        partial.set(Condition::Requester, Ok("ok".into()));
        assert_eq!(decide(&partial).unwrap_err().condition, Condition::Checks);
        // The review's other ends fail it as well: only its finding nothing passes.
        for outcome in [
            ReviewOutcome::CopilotRequested,
            ReviewOutcome::Refused,
            ReviewOutcome::Failed,
        ] {
            assert!(review_holds(&reviewed(outcome)).is_err(), "{outcome:?}");
        }
        assert!(review_holds(&reviewed(ReviewOutcome::Commented)).is_ok());
    }

    #[test]
    fn checks_need_a_check_run_and_every_required_check_passed() {
        use CheckResult::{Failed, Passed, Pending};
        // No check run at all: a passing status alone isn't enough.
        assert!(
            checks_hold(&[check("ci/legacy", true, false, Passed)])
                .unwrap_err()
                .contains("no check run")
        );
        // Required ones decide; an optional failure doesn't count.
        let held = checks_hold(&[
            check("test", true, true, Passed),
            check("lint", false, true, Failed),
        ])
        .unwrap();
        assert!(held.contains("1 required checks passed (test)"), "{held}");
        assert!(
            checks_hold(&[check("test", true, true, Pending)])
                .unwrap_err()
                .contains("haven't finished")
        );
        // With none required, every check must pass, but Proofkin's own status.
        assert!(
            checks_hold(&[
                check("test", false, true, Passed),
                check("lint", false, true, Failed)
            ])
            .unwrap_err()
            .contains("lint failed")
        );
        assert!(
            checks_hold(&[
                check("test", false, true, Passed),
                check("proofkin", false, false, Pending)
            ])
            .is_ok()
        );
        // GitHub's rollup, read.
        let parsed = parse_checks(&json!([
            {"name": "test", "status": "COMPLETED", "conclusion": "SUCCESS", "isRequired": true},
            {"name": "e2e", "status": "IN_PROGRESS", "conclusion": null, "isRequired": false},
            {"context": "ci/old", "state": "ERROR", "isRequired": false},
        ]));
        assert_eq!(
            parsed,
            vec![
                check("test", true, true, Passed),
                check("e2e", false, true, Pending),
                check("ci/old", false, false, Failed),
            ]
        );
        // Unresolved threads count, except those its own review started.
        let threads = [
            Thread {
                resolved: true,
                author: Some("bob".into()),
            },
            Thread {
                resolved: false,
                author: Some("Ada-Bot".into()),
            },
        ];
        assert!(threads_hold(&threads, "ada-bot").is_ok());
    }

    #[test]
    fn never_approve_paths_and_the_size_limit_decline() {
        let policy = auto();
        // The defaults: workflows, code owners and Proofkin's policy files.
        for path in [
            ".github/workflows/ci.yml",
            "CODEOWNERS",
            "docs/CODEOWNERS",
            ".proofkin/settings.json",
            "evidence/claims.json",
            "evidence/claims/1128-x.json",
        ] {
            let why = paths_hold(&[file(path, 1)], true, &policy).unwrap_err();
            assert!(why.contains(path), "{why}");
        }
        // The owner's own globs add to them, and a rename's old path counts.
        let mine = ApprovePolicy {
            never: names(&["*.lock", "infra/"]),
            ..auto()
        };
        assert!(paths_hold(&[file("Cargo.lock", 1)], true, &mine).is_err());
        assert!(paths_hold(&[file("Cargo.lock", 1)], true, &policy).is_ok());
        let renamed = ChangedFile {
            previous: Some("infra/main.tf".into()),
            ..file("ops/main.tf", 1)
        };
        assert!(paths_hold(&[renamed], true, &mine).is_err());
        // 1,000 changed lines by default; the owner's limit otherwise.
        assert!(
            paths_hold(
                &[file("src/a.rs", 600), file("src/b.rs", 400)],
                true,
                &policy
            )
            .is_ok()
        );
        let why = paths_hold(
            &[file("src/a.rs", 601), file("src/b.rs", 400)],
            true,
            &policy,
        )
        .unwrap_err();
        assert!(
            why.contains("1001 changed lines, over the limit of 1000"),
            "{why}"
        );
        let small = ApprovePolicy {
            max_lines: Some(10),
            ..auto()
        };
        assert!(paths_hold(&[file("src/a.rs", 11)], true, &small).is_err());
        // Files GitHub couldn't list all of can't be checked.
        assert!(paths_hold(&[], false, &policy).is_err());
    }

    #[test]
    fn the_hourly_limit_declines_once_reached() {
        let policy = auto();
        assert!(hourly_hold(9, &policy).is_ok());
        let why = hourly_hold(10, &policy).unwrap_err();
        assert!(why.contains("its limit is 10"), "{why}");
        let mine = ApprovePolicy {
            per_hour: Some(2),
            ..auto()
        };
        assert!(hourly_hold(1, &mine).is_ok());
        assert!(hourly_hold(2, &mine).is_err());
    }

    #[test]
    fn evidence_verifies_the_signed_work_is_in_the_head_and_its_signoffs_approved() {
        let boss = iroh::SecretKey::generate();
        let id = boss.public().to_string();
        let ask = approve_ask(&boss);
        let in_head: BTreeMap<String, bool> = [("c0ffee".to_owned(), true)].into();
        let held = evidence_hold(&ask, &id, &in_head).unwrap();
        assert!(held.contains("1 signed step (impl) verified"), "{held}");
        assert!(held.contains("1 sign-off approved"), "{held}");
        // The commit isn't in the head.
        let elsewhere: BTreeMap<String, bool> = [("c0ffee".to_owned(), false)].into();
        assert!(
            evidence_hold(&ask, &id, &elsewhere)
                .unwrap_err()
                .contains("isn't in the head")
        );
        // Another requester's work.
        let other = iroh::SecretKey::generate().public().to_string();
        assert!(
            evidence_hold(&ask, &other, &in_head)
                .unwrap_err()
                .contains("wasn't asked for by the requester")
        );
        // Output changed after signing.
        let mut forged = ask.clone();
        forged.work[0].output = "Something else".into();
        assert!(
            evidence_hold(&forged, &id, &in_head)
                .unwrap_err()
                .contains("doesn't verify")
        );
        // A rejected sign-off.
        let mut rejected = ask.clone();
        rejected.signoffs = vec![signoff(&boss, false)];
        assert!(
            evidence_hold(&rejected, &id, &in_head)
                .unwrap_err()
                .contains("sign-off ok")
        );
        // No signed work at all.
        let mut bare = ask.clone();
        bare.work.clear();
        assert!(
            evidence_hold(&bare, &id, &in_head)
                .unwrap_err()
                .contains("no signed work")
        );
    }

    #[tokio::test]
    async fn all_conditions_holding_approves_with_the_peers_account_and_an_explaining_body() {
        let setup = Setup::new();
        let ask = approve_ask(&setup.boss);
        let answer = setup.run(&ask).await;
        assert_eq!(answer.outcome, ApproveOutcome::Approved, "{answer:?}");
        assert_eq!(answer.login.as_deref(), Some("ada-bot"));
        assert_eq!(answer.head.as_deref(), Some("abc123"));
        assert_eq!(
            answer.url.as_deref(),
            Some("https://github.com/acme/app/pull/7#pullrequestreview-9")
        );
        assert_eq!(answer.model.as_deref(), Some("claude-opus-5.5"));
        let posted = setup.hub.posted();
        assert_eq!(posted.len(), 1, "one review, the approval");
        assert_eq!(posted[0]["event"], "APPROVE");
        assert_eq!(posted[0]["commit_id"], "abc123", "the exact head");
        let body = posted[0]["body"].as_str().unwrap();
        for said in [
            "Approved automatically by ada's Proofkin agent, for boss, on head abc123",
            "2. required checks: 1 required checks passed (test), 1 check run",
            "3. review threads: none unresolved",
            "4. its review: its review with claude-opus-5.5, code-review found nothing blocking",
            "5. paths and size: 12 lines changed in 1 file (limit 1000)",
            "6. hourly limit: 0 of 10",
            "7. Proofkin evidence: run 20260101-000000-abcde: 1 signed step (impl) verified",
            "Model and skill: claude-opus-5.5, code-review",
            "Evidence run: 20260101-000000-abcde",
            "never waives a condition",
        ] {
            assert!(body.contains(said), "{said:?} in:\n{body}");
        }
        assert_eq!(*setup.reviewer.reviews.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_failing_condition_declines_before_any_approval_or_model_review() {
        // Checks failed on the head: no review runs, nothing is posted.
        let mut setup = Setup::new();
        setup.hub.graph = graph("abc123", &[("test", true, "FAILURE")], &[]);
        let ask = approve_ask(&setup.boss);
        let answer = setup.run(&ask).await;
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert_eq!(answer.condition, Some(2));
        assert!(answer.reason.as_deref().unwrap().contains("test failed"));
        assert!(setup.hub.posted().is_empty());
        assert_eq!(*setup.reviewer.reviews.lock().unwrap(), 0);

        // The head moved on: condition 1.
        let mut setup = Setup::new();
        setup.hub.head = "def456".into();
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(1));
        assert!(answer.reason.unwrap().contains("moved on"));

        // The hourly limit: condition 6.
        let mut setup = Setup::new();
        setup.recent = 10;
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(6)
        );

        // A workflow change: condition 5.
        let mut setup = Setup::new();
        setup.hub.files = json!([{"filename": ".github/workflows/ci.yml", "additions": 1}]);
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(5)
        );

        // Another's unresolved thread: condition 3.
        let mut setup = Setup::new();
        setup.hub.graph = graph("abc123", &[("test", true, "SUCCESS")], &[(false, "bob")]);
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(3)
        );

        // The signed commit isn't in the head: condition 7.
        let mut setup = Setup::new();
        setup.hub.compare = "diverged";
        assert_eq!(
            setup.run(&approve_ask(&setup.boss)).await.condition,
            Some(7)
        );

        // Its own review requested changes: condition 4, and the model can't approve.
        let mut setup = Setup::new();
        setup.reviewer = FakeReviewer::new(ReviewOutcome::ChangesRequested);
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(4));
        assert_eq!(
            answer.review_url.as_deref(),
            Some("https://github.com/acme/app/pull/7#pullrequestreview-1")
        );
        assert!(setup.hub.posted().is_empty());

        // Its review of this head, posted already, counts without another model run.
        let mut setup = Setup::new();
        setup.hub.reviews = json!([{"user": {"login": "ada-bot"}, "commit_id": "abc123",
            "state": "CHANGES_REQUESTED", "html_url": "https://github.com/acme/app/pull/7#r-3"}]);
        let answer = setup.run(&approve_ask(&setup.boss)).await;
        assert_eq!(answer.condition, Some(4));
        assert_eq!(*setup.reviewer.reviews.lock().unwrap(), 0);

        // Approving turned off meanwhile: nothing is posted.
        let setup = Setup::new();
        let requester_id = setup.boss.public().to_string();
        let approving = Approving {
            hub: &setup.hub,
            reviewer: &setup.reviewer,
            offer: &setup.offer,
            policy: &setup.policy,
            requester: "boss",
            requester_id: &requester_id,
            login: "ada-bot",
            recent: 0,
        };
        let answer = approving
            .auto(&approve_ask(&setup.boss), "ada", || false)
            .await;
        assert_eq!(answer.outcome, ApproveOutcome::Declined);
        assert!(answer.reason.unwrap().contains("turned approving off"));
        assert!(setup.hub.posted().is_empty());
    }

    fn candidate(name: &str, login: &str, mode: ApproveMode) -> ApproverCandidate {
        ApproverCandidate {
            name: name.into(),
            login: login.into(),
            mode,
        }
    }

    fn approvals() -> Approvals {
        Approvals {
            required: 1,
            decision: Some("REVIEW_REQUIRED".into()),
            paths: vec![
                PathApproval {
                    pattern: "src/".into(),
                    owners: names(&["olga", "acme/web"]),
                    ..PathApproval::default()
                },
                PathApproval {
                    pattern: "docs/".into(),
                    owners: names(&["dora"]),
                    approved_by: Some("dora".into()),
                    ..PathApproval::default()
                },
            ],
            ..Approvals::default()
        }
    }

    #[test]
    fn missing_approvals_put_code_owned_paths_first() {
        let members: BTreeMap<String, Vec<String>> =
            [("acme/web".to_owned(), names(&["webby"]))].into();
        let needs = needs_of(&approvals(), &[], &members);
        let what: Vec<&str> = needs.iter().map(|n| n.what.as_str()).collect();
        assert_eq!(what, ["src/", "approvals"]);
        assert_eq!(needs[0].owners, names(&["olga", "webby"]));
        assert!(needs[0].path && !needs[1].path);
        // The count's code owners are every path's.
        assert_eq!(needs[1].owners, names(&["dora", "olga", "webby"]));
        // A peer's approval by a code owner covers its path and the count.
        assert!(needs_of(&approvals(), &names(&["webby"]), &members).is_empty());
        // The last push needs someone else's approval.
        let mut pushed = approvals();
        pushed.paths.clear();
        pushed.approved = names(&["dora"]);
        pushed.last_push = Some(LastPush {
            pusher: "worker-bot".into(),
            approved: false,
        });
        let needs = needs_of(&pushed, &[], &members);
        assert_eq!(needs[0].what, "last push");
        // Ready, or changes requested: nothing a peer's approval does.
        let mut ready = approvals();
        ready.ready = true;
        assert!(needs_of(&ready, &[], &members).is_empty());
        let mut changes = approvals();
        changes.decision = Some("CHANGES_REQUESTED".into());
        assert!(needs_of(&changes, &[], &members).is_empty());
    }

    #[test]
    fn the_boss_asks_code_owners_that_approve_automatically_first() {
        use ApproveMode::{Ask, Auto};
        let members = BTreeMap::new();
        let needs = needs_of(&approvals(), &[], &members);
        let candidates = vec![
            candidate("anna", "anna-bot", Auto),
            candidate("olga", "olga", Ask),
            candidate("zed", "olga", Auto),
        ];
        let chosen = |candidates: &[ApproverCandidate], approvers| {
            choose_approver(&needs, candidates, approvers, &[], &[], &[])
                .map(|(need, c)| (need.what, c.name))
        };
        // 1. A code owner whose peer approves automatically, for the path.
        assert_eq!(
            chosen(&candidates, Approvers::Auto),
            Some(("src/".into(), "zed".into()))
        );
        // 3. Without one, a code owner whose peer asks its owner; never a non-owner for a path.
        let without = vec![candidates[0].clone(), candidates[1].clone()];
        assert_eq!(
            chosen(&without, Approvers::Auto),
            Some(("src/".into(), "olga".into()))
        );
        // 2. For the count, other automatic approvers come before asking owners.
        let only_anna = vec![candidates[0].clone()];
        assert_eq!(
            chosen(&only_anna, Approvers::Auto),
            Some(("approvals".into(), "anna".into()))
        );
        // approvers=ask asks only peers whose owners answer.
        assert_eq!(
            chosen(&candidates, Approvers::Ask),
            Some(("src/".into(), "olga".into()))
        );
        assert_eq!(chosen(&only_anna, Approvers::Ask), None);
        // approvers=people and none ask no peer: people are asked by the step.
        assert_eq!(chosen(&candidates, Approvers::People), None);
        assert_eq!(chosen(&candidates, Approvers::Nobody), None);
    }

    #[test]
    fn the_author_the_last_pusher_and_the_works_own_agent_are_left_out() {
        use ApproveMode::Auto;
        let needs = vec![Need {
            what: "approvals".into(),
            owners: Vec::new(),
            path: false,
        }];
        let candidates = vec![
            candidate("author-peer", "alice", Auto),
            candidate("pusher-peer", "pushy", Auto),
            candidate("worker", "worker-bot", Auto),
            candidate("zoe", "zoe-bot", Auto),
        ];
        let excluded = names(&["Alice", "pushy"]);
        let workers = names(&["worker"]);
        let pick = |candidates: &[ApproverCandidate]| {
            choose_approver(
                &needs,
                candidates,
                Approvers::Auto,
                &excluded,
                &workers,
                &[],
            )
            .map(|(_, c)| c.name)
        };
        assert_eq!(pick(&candidates), Some("zoe".into()));
        // The work's own agent only while no other can approve.
        assert_eq!(pick(&candidates[..3]), Some("worker".into()));
        // The author and the last pusher never.
        assert_eq!(pick(&candidates[..2]), None);
    }

    #[test]
    fn a_declined_or_timed_out_peer_is_passed_over_for_the_next() {
        use ApproveMode::{Ask, Auto};
        let needs = needs_of(&approvals(), &[], &BTreeMap::new());
        let candidates = vec![
            candidate("first", "olga", Auto),
            candidate("second", "olga", Ask),
        ];
        let next = |tried: &[&str]| {
            choose_approver(
                &needs,
                &candidates,
                Approvers::Auto,
                &[],
                &[],
                &names(tried),
            )
            .map(|(_, c)| c.name)
        };
        assert_eq!(next(&[]), Some("first".into()));
        assert_eq!(next(&["first"]), Some("second".into()));
        assert_eq!(next(&["first", "second"]), None);
    }

    #[test]
    fn an_approval_request_is_checked_before_anything_runs() {
        let boss = iroh::SecretKey::generate();
        let ask = approve_ask(&boss);
        assert_eq!(ask.malformed(), None);
        let mut elsewhere = ask.clone();
        elsewhere.url = "https://evil.example/acme/app/pull/7".into();
        assert!(elsewhere.malformed().is_some());
        let mut headless = ask.clone();
        headless.head = "main; rm -rf".into();
        assert!(headless.malformed().is_some());
        // The review it runs is of the same head, with the evidence in short.
        let review = ask.review_ask();
        assert_eq!(review.head.as_deref(), Some("abc123"));
        assert!(review.evidence.unwrap().contains("impl by worker"));
        // Plan text's approvers=.
        for (text, approvers) in [
            ("auto", Approvers::Auto),
            ("ask", Approvers::Ask),
            ("people", Approvers::People),
            ("none", Approvers::Nobody),
        ] {
            assert_eq!(Approvers::parse(text), Some(approvers));
            assert_eq!(approvers.as_str(), text);
        }
        assert_eq!(Approvers::parse("everyone"), None);
    }
}
