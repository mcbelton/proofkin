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
//!
//! An automatic approval's body starts "Automated approval by Proofkin for <owner>: its
//! conditions held" (#1209), so that readers and audits tell it from a person's. Its owner
//! may post automatic decisions as a comment review instead (`comment_only`), which counts
//! toward no required review; and a profile, or its enterprise, may forbid automatic
//! approvals ([`AutoPolicy`]): `auto` is refused, and asks the owner where it was set.

use std::collections::BTreeMap;
use std::path::PathBuf;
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
use crate::trust::{Own, TrustStore};

mod approving;
mod choosing;
mod conditions;
mod modes;
mod opt_in;
mod request;

pub(crate) use approving::{Approving, HEAD_QUERY, head_variables, parse_head};
pub use choosing::{
    ApproverCandidate, Need, PeerApprovalLine, PeerApprovalState, choose_approver, needs_of,
};
pub use conditions::{
    ChangedFile, CheckResult, CheckState, Condition, Decline, Facts, Thread, approval_body,
    automated_body, checks_hold, decide, evidence_hold, hourly_hold, parse_checks, paths_hold,
    review_holds, threads_hold,
};
pub use modes::{
    ApproveMode, AutoApprove, AutoPolicy, AutoSource, enterprise_auto_sources,
    enterprise_auto_sources_in, managed_approve_auto, managed_settings_paths,
    managed_settings_paths_in,
};
pub use opt_in::{ApprovePolicy, OtherPerson, confirm_people};
pub use request::{ApproveAnswer, ApproveAsk, ApproveOutcome, Approvers, SignedWork};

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
/// How an automatic decision's review body starts, then the owner (#1209): readers and
/// audits tell it from a person's review by it.
pub const AUTOMATED: &str = "Automated approval by Proofkin for";
/// The managed settings file's name, in its folder (see [`managed_settings_paths`]).
pub const MANAGED_SETTINGS_FILE: &str = "managed-settings.json";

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
    use crate::pulls::peer_review::ReviewEngine;

    pub(crate) fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    pub(super) fn store() -> (tempfile::TempDir, ShareStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ShareStore::with_data(dir.path().join("data"));
        (dir, store)
    }

    pub(super) fn auto() -> ApprovePolicy {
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

    pub(super) fn signoff(boss: &iroh::SecretKey, approved: bool) -> SignOff {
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

    pub(super) fn check(name: &str, required: bool, run: bool, state: CheckResult) -> CheckState {
        CheckState {
            name: name.into(),
            required,
            run,
            state,
        }
    }

    pub(super) fn file(path: &str, lines: u64) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            previous: None,
            lines,
        }
    }

    pub(super) fn reviewed(outcome: ReviewOutcome) -> ReviewAnswer {
        ReviewAnswer {
            outcome,
            url: Some("https://github.com/acme/app/pull/7#pullrequestreview-1".into()),
            findings: 1,
            unthreaded: Some(0),
            unread: Vec::new(),
            rated: Vec::new(),
            head: Some("abc123".into()),
            engine: "skill:code-review".into(),
            model: Some("claude-opus-5.5".into()),
            login: Some("ada-bot".into()),
            checks_fixes: false,
            error: (outcome == ReviewOutcome::Failed).then(|| "the model timed out".into()),
        }
    }

    /// GitHub as the approver's account sees pull request 7 of acme/app.
    pub(crate) struct FakeHub {
        /// The head GitHub reports.
        pub(super) head: String,
        pub(super) files: Value,
        /// The answer to the head query.
        pub(super) graph: Value,
        /// What comparing a signed commit with the head says.
        pub(super) compare: &'static str,
        pub(super) reviews: Value,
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
    pub(super) fn graph(
        head: &str,
        checks: &[(&str, bool, &str)],
        threads: &[(bool, &str)],
    ) -> Value {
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
        pub(super) reviews: Mutex<usize>,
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

    pub(super) fn resolved() -> ResolvedOffer {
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
            requester: None,
        }
    }
}
