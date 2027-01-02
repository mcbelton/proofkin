//! What a pull request still needs approved, and by whom (#1126): the base branch's
//! approval policy (its rulesets, classic branch protection and code owners), the pull
//! request's reviews, and what is missing from them. A pull request step reads the policy
//! on each head and the reviews on each poll, asks the people who can approve what is
//! missing, and waits for them, saying so on its card.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::approval_need::{self, ApprovalNeed};
use crate::tracker::{Api, GhApi, Reply};

/// The GitHub calls the approvals need (the GitHub CLI; a fake in tests).
#[async_trait]
pub(crate) trait Hub: Send + Sync {
    /// REST `endpoint`'s JSON answer; an HTTP error fails with GitHub's message.
    async fn get(&self, endpoint: &str) -> Result<Value>;
    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply>;
    async fn post(&self, endpoint: &str, body: Value) -> Result<()>;
}

#[async_trait]
impl Hub for GhApi {
    async fn get(&self, endpoint: &str) -> Result<Value> {
        self.rest("GET", endpoint, None).await
    }

    async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
        Api::graphql(self, query, variables).await
    }

    async fn post(&self, endpoint: &str, body: Value) -> Result<()> {
        self.rest("POST", endpoint, Some(&body)).await.map(|_| ())
    }
}

/// What the base branch requires before a pull request into it can merge, as far as this
/// account can read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// Approving reviews it requires.
    pub required: u32,
    /// Whether code owners must approve the paths they own.
    pub code_owners: bool,
    /// Whether the last push must be approved by someone other than its pusher.
    pub last_push: bool,
    /// Whether a push dismisses earlier approvals.
    pub dismiss_stale: bool,
    /// The pull request's changed paths code owners own, by CODEOWNERS rule.
    pub owned: Vec<OwnedPaths>,
    /// What couldn't be read, in words ("classic branch protection: Not Found").
    pub unreadable: Vec<String>,
}

impl Policy {
    /// A policy none of which could be read, for `why`: GitHub's review decision decides.
    pub fn unreadable(why: impl Into<String>) -> Self {
        Self {
            unreadable: vec![why.into()],
            ..Self::default()
        }
    }
}

/// Changed paths one CODEOWNERS rule gives to its owners.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedPaths {
    /// The rule's pattern, as CODEOWNERS writes it ("src/", "*.js").
    pub pattern: String,
    pub owners: Vec<Owner>,
}

/// A code owner: a user or a team.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub reviewer: Reviewer,
    /// For a team: its members' logins, if this account can read them.
    pub members: Option<Vec<String>>,
}

/// Someone GitHub can be asked to request a review from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reviewer {
    User(String),
    Team { org: String, slug: String },
}

impl Reviewer {
    /// Its name as GitHub mentions it, without `@`: `alice`, or `acme/web` for a team.
    pub fn name(&self) -> String {
        match self {
            Reviewer::User(login) => login.clone(),
            Reviewer::Team { org, slug } => format!("{org}/{slug}"),
        }
    }

    fn is(&self, other: &Reviewer) -> bool {
        self.name().eq_ignore_ascii_case(&other.name())
    }
}

/// A reviewer's latest review that approves or requests changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestReview {
    pub login: String,
    /// APPROVED, CHANGES_REQUESTED or DISMISSED.
    pub state: String,
    /// The head it reviewed.
    pub commit: Option<String>,
}

/// A pull request's reviews as GitHub reports them now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullReviews {
    /// APPROVED, REVIEW_REQUIRED or CHANGES_REQUESTED; none when no review is required.
    pub decision: Option<String>,
    pub author: Option<String>,
    /// The account reading them: the step's own, which pushes its rounds.
    pub viewer: Option<String>,
    /// The account that committed the head (its committer's, else its author's), which
    /// GitHub takes as its pusher when someone else pushed it. Of a commit made on GitHub's
    /// pages, such as Update branch's, it is the author: GitHub itself is its committer.
    pub head_committer: Option<String>,
    pub reviews: Vec<LatestReview>,
    /// Whose reviews are requested now.
    pub requested: Vec<Reviewer>,
}

/// What a pull request still needs approved, as its step's card and `proofkin pr approvals`
/// show it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approvals {
    /// Approving reviews the base branch requires (0 when none, or when unreadable).
    #[serde(default)]
    pub required: u32,
    /// Who approved, counting as GitHub counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved: Vec<String>,
    /// GitHub's review decision: APPROVED, REVIEW_REQUIRED or CHANGES_REQUESTED, none when
    /// it requires no review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    /// The changed paths code owners must approve.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<PathApproval>,
    /// Whose approvals a newer push made stale.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale: Vec<String>,
    /// When the last push needs someone else's approval: who pushed it, and whether
    /// someone else approved it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_push: Option<LastPush>,
    /// Who couldn't be asked to review, and why ("@bob: not a collaborator").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_asked: Vec<String>,
    /// What of the policy couldn't be read: GitHub's review decision decides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable: Vec<String>,
    /// Whether it has the approvals the policy requires.
    #[serde(default)]
    pub ready: bool,
}

/// Changed paths their code owners must approve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathApproval {
    pub pattern: String,
    /// Who may approve them: logins, and teams as `org/slug`.
    pub owners: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    /// When the step last asked one of the owners (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastPush {
    pub pusher: String,
    pub approved: bool,
    /// Who approved an earlier head and was asked to review this push, the step's own,
    /// again (#1208).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asked_again: Vec<String>,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn mention(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("@{name}"))
        .collect::<Vec<_>>()
        .join(" or ")
}

/// How long ago `elapsed_ms` was, in words: "just now", "12 min ago", "3 h ago".
fn ago(elapsed_ms: u64) -> String {
    let minutes = elapsed_ms / 60_000;
    match minutes {
        0 => "just now".to_owned(),
        1..60 => format!("{minutes} min ago"),
        60..2880 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    }
}

impl Approvals {
    /// Whether it has the approvals it needs because someone gave them: not while no review is
    /// required, nor when what is couldn't be read and GitHub doesn't say.
    pub(crate) fn given(&self) -> bool {
        self.ready
            && (self.decision.as_deref() == Some("APPROVED")
                || self.unreadable.is_empty() && !self.approved.is_empty())
    }

    /// What it still needs, for the step's wait ("1 of 2 approving reviews still needed",
    /// "code owners (@alice or @bob) must approve src/"); empty once it has what the policy
    /// requires.
    pub fn missing(&self) -> Vec<String> {
        if self.ready {
            return Vec::new();
        }
        let mut missing = Vec::new();
        let count = u32::try_from(self.approved.len()).unwrap_or(u32::MAX);
        if count < self.required {
            missing.push(format!(
                "{} of {} approving reviews still needed",
                self.required - count,
                self.required
            ));
        }
        for path in self.paths.iter().filter(|path| path.approved_by.is_none()) {
            missing.push(format!(
                "code owners ({}) must approve {}",
                mention(&path.owners),
                path.pattern
            ));
        }
        if let Some(push) = self.last_push.as_ref().filter(|push| !push.approved) {
            missing.push(if push.asked_again.is_empty() {
                format!(
                    "an approval of the last push from someone other than @{}",
                    push.pusher
                )
            } else {
                format!(
                    "a review of the new push from {}",
                    mention(&push.asked_again)
                )
            });
        }
        if missing.is_empty() {
            missing.push(
                if self.decision.as_deref() == Some("CHANGES_REQUESTED") {
                    "the reviewers who requested changes"
                } else {
                    "the approvals GitHub requires"
                }
                .to_owned(),
            );
        }
        missing
    }

    /// The approvals line, as of `now_ms`: "Approvals: 1 of 2 · src/: needs @alice or @bob
    /// (asked 12 min ago) · docs/: ✓ @carol".
    pub fn summary(&self, now_ms: u64) -> String {
        let count = self.approved.len();
        let mut parts = vec![if self.required > 0 {
            format!("Approvals: {count} of {}", self.required)
        } else {
            match self.decision.as_deref() {
                Some("APPROVED") => "Approvals: ✓ approved".to_owned(),
                Some("CHANGES_REQUESTED") => "Approvals: changes requested".to_owned(),
                Some(_) => format!("Approvals: {count}, GitHub requires more"),
                None => "Approvals: none required".to_owned(),
            }
        }];
        if self.required > 0 && self.decision.as_deref() == Some("CHANGES_REQUESTED") {
            parts.push("changes requested".to_owned());
        }
        for path in &self.paths {
            parts.push(match &path.approved_by {
                Some(by) => format!("{}: ✓ @{by}", path.pattern),
                None => {
                    let asked = path.asked_ms.map_or_else(String::new, |at| {
                        format!(" (asked {})", ago(now_ms.saturating_sub(at)))
                    });
                    format!("{}: needs {}{asked}", path.pattern, mention(&path.owners))
                }
            });
        }
        if !self.stale.is_empty() {
            let names: Vec<String> = self.stale.iter().map(|n| format!("@{n}")).collect();
            parts.push(format!("stale after a push: {}", names.join(", ")));
        }
        if let Some(push) = self.last_push.as_ref().filter(|push| !push.approved) {
            parts.push(if push.asked_again.is_empty() {
                format!(
                    "last push by @{}: needs someone else's approval",
                    push.pusher
                )
            } else {
                format!(
                    "last push by @{}: waits for a review of the new push from {}",
                    push.pusher,
                    mention(&push.asked_again)
                )
            });
        }
        for why in &self.not_asked {
            parts.push(format!("couldn't ask {why}"));
        }
        for what in &self.unreadable {
            parts.push(format!("couldn't read {what}"));
        }
        parts.join(" · ")
    }
}

/// What `reviews` still need under `policy` on head `head`, which `pusher` pushed. `asked`
/// says when the step asked each reviewer (by lower-case name, Unix milliseconds).
///
/// It is ready with GitHub's decision APPROVED, never with another decision, and without a
/// decision (no review required) once nothing the readable policy requires is missing: a
/// policy that can't be read leaves it to GitHub.
pub fn work_out(
    policy: &Policy,
    reviews: &PullReviews,
    head: &str,
    pusher: Option<&str>,
    asked: &BTreeMap<String, u64>,
) -> Approvals {
    let author = reviews.author.as_deref();
    let mut approved: Vec<String> = Vec::new();
    let mut stale: Vec<String> = Vec::new();
    for review in &reviews.reviews {
        if author.is_some_and(|author| same(author, &review.login)) {
            continue; // GitHub doesn't count its author's reviews.
        }
        let on_head = review.commit.as_deref() == Some(head);
        match review.state.as_str() {
            "APPROVED" if policy.dismiss_stale && !on_head => stale.push(review.login.clone()),
            "APPROVED" => approved.push(review.login.clone()),
            "DISMISSED" if !on_head => stale.push(review.login.clone()),
            _ => {}
        }
    }
    let approves = |login: &str| approved.iter().any(|a| same(a, login));
    let paths: Vec<PathApproval> = policy
        .owned
        .iter()
        .map(|owned| {
            let approved_by = owned.owners.iter().find_map(|owner| match &owner.reviewer {
                Reviewer::User(login) => approves(login).then(|| login.clone()),
                Reviewer::Team { .. } => owner
                    .members
                    .as_ref()
                    .and_then(|members| members.iter().find(|m| approves(m)).cloned()),
            });
            let asked_ms = owned
                .owners
                .iter()
                .filter_map(|owner| asked.get(&owner.reviewer.name().to_ascii_lowercase()))
                .max()
                .copied();
            PathApproval {
                pattern: owned.pattern.clone(),
                owners: owned.owners.iter().map(|o| o.reviewer.name()).collect(),
                approved_by,
                asked_ms,
            }
        })
        .collect();
    let last_push = pusher.filter(|_| policy.last_push).map(|pusher| LastPush {
        pusher: pusher.to_owned(),
        approved: reviews.reviews.iter().any(|review| {
            review.state == "APPROVED"
                && review.commit.as_deref() == Some(head)
                && !same(&review.login, pusher)
                && author.is_none_or(|author| !same(author, &review.login))
        }),
        asked_again: Vec::new(),
    });
    let count = u32::try_from(approved.len()).unwrap_or(u32::MAX);
    let complete = count >= policy.required
        && paths.iter().all(|path| path.approved_by.is_some())
        && last_push.as_ref().is_none_or(|push| push.approved);
    let ready = match reviews.decision.as_deref() {
        Some("APPROVED") => true,
        Some(_) => false,
        None => complete,
    };
    Approvals {
        required: policy.required,
        approved,
        decision: reviews.decision.clone(),
        paths,
        stale,
        last_push,
        not_asked: Vec::new(),
        unreadable: policy.unreadable.clone(),
        ready,
    }
}

/// Whom to ask to review so that `approvals` can be met: the owners of the paths no code
/// owner approved, and the plan's `reviewers` who haven't approved. Never the author or
/// `pusher`, as GitHub doesn't count their approvals, nor anyone whose review is requested
/// already. None once it is ready.
pub fn to_ask(
    policy: &Policy,
    reviews: &PullReviews,
    approvals: &Approvals,
    reviewers: &[String],
    pusher: Option<&str>,
) -> Vec<Reviewer> {
    if approvals.ready {
        return Vec::new();
    }
    let uncovered = policy
        .owned
        .iter()
        .zip(&approvals.paths)
        .filter(|(_, path)| path.approved_by.is_none())
        .flat_map(|(owned, _)| owned.owners.iter().map(|owner| owner.reviewer.clone()));
    let planned = reviewers
        .iter()
        .filter(|login| !approvals.approved.iter().any(|a| same(a, login)))
        .map(|login| Reviewer::User(login.clone()));
    let mut asking: Vec<Reviewer> = Vec::new();
    for reviewer in uncovered.chain(planned) {
        let excluded = match &reviewer {
            Reviewer::User(login) => [reviews.author.as_deref(), pusher]
                .into_iter()
                .flatten()
                .any(|not| same(not, login)),
            Reviewer::Team { .. } => false,
        };
        let requested = reviews.requested.iter().any(|r| r.is(&reviewer));
        if !excluded && !requested && !asking.iter().any(|r| r.is(&reviewer)) {
            asking.push(reviewer);
        }
    }
    asking
}

/// Who approved a head before `head` (by their latest review: approving, or dismissed),
/// other than the pull request's author and `pusher`, whose approvals GitHub doesn't count.
fn approved_before(reviews: &PullReviews, head: &str, pusher: &str) -> Vec<String> {
    let author = reviews.author.as_deref();
    let mut logins: Vec<String> = Vec::new();
    for review in &reviews.reviews {
        let earlier = matches!(review.state.as_str(), "APPROVED" | "DISMISSED")
            && review.commit.as_deref() != Some(head);
        let counts = name_ok(&review.login)
            && !same(&review.login, pusher)
            && author.is_none_or(|author| !same(author, &review.login));
        if earlier && counts && !logins.iter().any(|login| same(login, &review.login)) {
            logins.push(review.login.clone());
        }
    }
    logins
}

/// What a pull request says when its step pushed `head` after `approvers` approved an
/// earlier head, and asked them to review the new push (#1208).
fn last_push_notice(head: &str, approvers: &[String]) -> String {
    let short: String = head.chars().take(7).collect();
    let names: Vec<String> = approvers.iter().map(|name| format!("@{name}")).collect();
    let names = match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    };
    format!(
        "Proofkin pushed `{short}` after {names} approved an earlier commit. The base branch \
         requires an approval of the most recent push from someone other than the account \
         that pushed it, so Proofkin asked {names} to review the new push; this pull request \
         waits for that review."
    )
}

/// Whether base branch `base` of repository `slug` requires signed commits, by its
/// rulesets or its classic branch protection (#1208). Fails when neither can be read.
pub(crate) async fn signatures_required(hub: &dyn Hub, slug: &str, base: &str) -> Result<bool> {
    let branch = branch_path(base);
    let rules = hub
        .get(&format!("repos/{slug}/rules/branches/{branch}"))
        .await;
    if let Ok(rules) = &rules
        && rules
            .as_array()
            .into_iter()
            .flatten()
            .any(|rule| rule["type"] == "required_signatures")
    {
        return Ok(true);
    }
    match hub
        .get(&format!("repos/{slug}/branches/{branch}/protection"))
        .await
    {
        Ok(protection) => Ok(protection["required_signatures"]["enabled"] == true),
        Err(error) if format!("{error:#}").contains("Branch not protected") => rules.map(|_| false),
        Err(error) => rules.map(|_| false).map_err(|_| error),
    }
}

/// When a pull request step asks people for the approvals it lacks (#1128).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeopleAsk {
    /// Right away (no peer approves for the boss).
    #[default]
    Now,
    /// Once peers had [`super::peer_approve::APPROVE_WAIT`] on a head to approve it.
    AfterPeers,
    /// Never (`approvers=none`).
    Never,
}

impl PeopleAsk {
    pub fn is_now(&self) -> bool {
        *self == Self::Now
    }
}

/// A pull request step's view of its approvals, kept across its polls: the policy of the
/// head it read it for, whom it asked on which head, and the heads it pushed itself.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    policy: Option<(String, Policy)>,
    /// The agent doesn't follow approvals: GitHub's merge state decides.
    off: bool,
    /// By lower-case name: the head it asked them on, and when.
    asked: BTreeMap<String, (String, u64)>,
    /// By lower-case name: why GitHub refused to ask them ("@bob: …").
    not_asked: BTreeMap<String, String>,
    /// Heads this step's agent pushed: its own account is their pusher.
    own_heads: std::collections::HashSet<String>,
    /// When it asks people.
    people: PeopleAsk,
    /// The head it last saw, and since when (Unix milliseconds).
    seen: Option<(String, u64)>,
    /// What to say on the pull request, once (see [`Watch::take_notice`]).
    notice: Option<String>,
    /// The heads it said why it asked again on.
    noticed: std::collections::HashSet<String>,
    /// The approval still needed, and the head it was last worked out for (#4783).
    need: Option<(String, ApprovalNeed)>,
}

impl Watch {
    /// For a pull request opened (or found) at `head`, with reviews asked already of
    /// `reviewing` at `asked_ms`.
    pub(crate) fn new(head: &str, reviewing: &[&str], asked_ms: u64) -> Self {
        Self {
            asked: reviewing
                .iter()
                .map(|login| (login.to_ascii_lowercase(), (head.to_owned(), asked_ms)))
                .collect(),
            own_heads: [head.to_owned()].into(),
            ..Self::default()
        }
    }

    /// Sets when it asks people (see [`PeopleAsk`]).
    pub(crate) fn ask_people(&mut self, people: PeopleAsk) {
        self.people = people;
    }

    /// Whether people may be asked now that the head is `head` at `now_ms`: peers get
    /// their turn on each new head first.
    pub(crate) fn people_now(&mut self, head: &str, now_ms: u64) -> bool {
        if self.seen.as_ref().is_none_or(|(at, _)| at != head) {
            self.seen = Some((head.to_owned(), now_ms));
        }
        match self.people {
            PeopleAsk::Now => true,
            PeopleAsk::Never => false,
            PeopleAsk::AfterPeers => {
                let since = self.seen.as_ref().map_or(now_ms, |(_, since)| *since);
                let wait = super::peer_approve::APPROVE_WAIT.as_millis() as u64;
                now_ms >= since.saturating_add(wait)
            }
        }
    }

    /// The step's agent pushed `commit` to the pull request.
    pub(crate) fn pushed(&mut self, commit: &str) {
        self.own_heads.insert(commit.to_owned());
    }

    /// What pull request `number` of folder `share` needs approved now that its head is
    /// `head` on base branch `base`, after asking for the reviews it lacks (code owners of
    /// what no one approved, and the plan's `reviewers`), each once per head. None when
    /// the agent doesn't follow approvals or GitHub didn't report the reviews: GitHub's
    /// merge state decides then.
    pub(crate) async fn poll(
        &mut self,
        pulls: &dyn super::PullRequests,
        share: &str,
        number: u64,
        base: Option<&str>,
        head: &str,
        reviewers: &[String],
    ) -> Option<Approvals> {
        if self.off {
            return None;
        }
        let read = self.policy.as_ref().filter(|(at, _)| at == head).is_none();
        if read {
            let read = match base {
                None => Ok(Some(Policy::unreadable(
                    "the base branch: GitHub didn't report it",
                ))),
                Some(base) => pulls.approval_policy(share, number, base).await,
            };
            match read {
                Ok(Some(policy)) => self.policy = Some((head.to_owned(), policy)),
                Ok(None) => {
                    self.off = true;
                    return None;
                }
                // Read again on the next poll; GitHub's review decision decides meanwhile.
                Err(error) => {
                    let why = format!("the approval policy: {}", said(&error));
                    self.policy = Some((String::new(), Policy::unreadable(why)));
                }
            }
        }
        let policy = self.policy.as_ref().map(|(_, policy)| policy.clone())?;
        let reviews = pulls.approval_reviews(share, number).await.ok()?;
        let pusher = if self.own_heads.contains(head) {
            reviews.viewer.as_deref()
        } else {
            reviews.head_committer.as_deref()
        };
        let mut approvals = work_out(&policy, &reviews, head, pusher, &self.asked_ms());
        let people = self.people_now(head, crate::check_history::now_ms());
        let asking = if people {
            to_ask(&policy, &reviews, &approvals, reviewers, pusher)
        } else {
            Vec::new()
        };
        let mut asked_now = false;
        for reviewer in asking {
            let key = reviewer.name().to_ascii_lowercase();
            let asked_here = self.asked.get(&key).is_some_and(|(at, _)| at == head);
            if asked_here || self.not_asked.contains_key(&key) {
                continue;
            }
            match pulls.request_review(share, number, &reviewer).await {
                Ok(()) => {
                    let now = crate::check_history::now_ms();
                    self.asked.insert(key, (head.to_owned(), now));
                    asked_now = true;
                }
                Err(error) => {
                    let why = format!("@{}: {}", reviewer.name(), said(&error));
                    self.not_asked.insert(key, why);
                }
            }
        }
        // Its own push after an approval, when the base branch requires an approval of the
        // most recent push (#1208): those who approved an earlier head are asked to review
        // the new one, once, and the pull request says why.
        let mut again: Vec<String> = Vec::new();
        if let Some(pusher) = pusher.filter(|_| people && self.own_heads.contains(head))
            && approvals
                .last_push
                .as_ref()
                .is_some_and(|push| !push.approved)
        {
            for login in approved_before(&reviews, head, pusher) {
                let key = login.to_ascii_lowercase();
                if self.not_asked.contains_key(&key) {
                    continue;
                }
                let reviewer = Reviewer::User(login.clone());
                let asked_here = self.asked.get(&key).is_some_and(|(at, _)| at == head);
                if !asked_here && !reviews.requested.iter().any(|r| r.is(&reviewer)) {
                    match pulls.request_review(share, number, &reviewer).await {
                        Ok(()) => {
                            let now = crate::check_history::now_ms();
                            self.asked.insert(key, (head.to_owned(), now));
                            asked_now = true;
                        }
                        Err(error) => {
                            let why = format!("@{login}: {}", said(&error));
                            self.not_asked.insert(key, why);
                            continue;
                        }
                    }
                }
                again.push(login);
            }
            if !again.is_empty() && self.noticed.insert(head.to_owned()) {
                self.notice = Some(last_push_notice(head, &again));
            }
        }
        if asked_now {
            approvals = work_out(&policy, &reviews, head, pusher, &self.asked_ms());
        }
        if let Some(push) = approvals.last_push.as_mut() {
            push.asked_again = again;
        }
        approvals.not_asked = self.not_asked.values().cloned().collect();
        self.need = approval_need::need(&policy, &reviews, &approvals, head, pusher)
            .map(|need| (head.to_owned(), need));
        Some(approvals)
    }

    /// The approval the pull request still needs at `head`, as the last poll that read its
    /// reviews found it (#4783).
    pub(crate) fn need(&self, head: &str) -> Option<&ApprovalNeed> {
        let (at, need) = self.need.as_ref()?;
        (at == head).then_some(need)
    }

    /// What to say on the pull request after the last poll, once: why it asked people who
    /// approved an earlier head to review its new push again (#1208).
    pub(crate) fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }

    /// The people (not teams) it asked to review, by lower-case login.
    pub(crate) fn asked_people(&self) -> impl Iterator<Item = &str> {
        self.asked
            .keys()
            .map(String::as_str)
            .filter(|name| !name.contains('/'))
    }

    fn asked_ms(&self) -> BTreeMap<String, u64> {
        self.asked
            .iter()
            .map(|(name, (_, at))| (name.clone(), *at))
            .collect()
    }
}

/// Whether `name` is safe in a REST path: a login, an organization or a team slug.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !name.starts_with('.')
}

/// `branch` for a REST path: anything but letters, digits, `-`, `_`, `.` and `/`
/// percent-encoded.
pub(crate) fn branch_path(branch: &str) -> String {
    let mut path = String::new();
    for byte in branch.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/') {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    path
}

pub(crate) fn said(error: &anyhow::Error) -> String {
    let text = crate::redact::redact(&format!("{error:#}")).0;
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn count(value: &Value) -> u32 {
    value
        .as_u64()
        .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// Adds the `pull_request` rules of the base branch's rulesets (as
/// `GET /repos/{o}/{r}/rules/branches/{branch}` answers) to `policy`.
pub(crate) fn add_rules(policy: &mut Policy, rules: &Value) {
    let rules = rules.as_array().into_iter().flatten();
    for rule in rules.filter(|rule| rule["type"] == "pull_request") {
        let p = &rule["parameters"];
        policy.required = policy
            .required
            .max(count(&p["required_approving_review_count"]));
        policy.code_owners |= p["require_code_owner_review"] == true;
        policy.last_push |= p["require_last_push_approval"] == true;
        policy.dismiss_stale |= p["dismiss_stale_reviews_on_push"] == true;
    }
}

/// Adds classic branch protection (as `GET /repos/{o}/{r}/branches/{branch}/protection`
/// answers) to `policy`.
pub(crate) fn add_protection(policy: &mut Policy, protection: &Value) {
    let p = &protection["required_pull_request_reviews"];
    if !p.is_object() {
        return;
    }
    policy.required = policy
        .required
        .max(count(&p["required_approving_review_count"]));
    policy.code_owners |= p["require_code_owner_reviews"] == true;
    policy.last_push |= p["require_last_push_approval"] == true;
    policy.dismiss_stale |= p["dismiss_stale_reviews"] == true;
}

/// Reads the approval policy of base branch `base` of repository `slug` for pull request
/// `number`: its rulesets, its classic branch protection and, when code owners must
/// approve, the paths they own among the pull request's changes. What this account can't
/// read is noted in the policy, not failed.
pub(crate) async fn read_policy(
    hub: &dyn Hub,
    slug: &str,
    number: u64,
    base: &str,
) -> Result<Policy> {
    // The rules a pull request step names read the same way (#2496).
    let rules = super::merge_rules::read_branch(hub, slug, base).await;
    policy_of(hub, slug, number, base, rules).await
}

/// [`read_policy`], from the base branch's `rules` read already.
pub(crate) async fn policy_of(
    hub: &dyn Hub,
    slug: &str,
    number: u64,
    base: &str,
    rules: super::merge_rules::BranchRules,
) -> Result<Policy> {
    let (owner, name) = slug
        .split_once('/')
        .context("expected a GitHub owner/repo")?;
    let mut policy = rules.policy;
    if let Some(said) = rules.rules_error {
        policy
            .unreadable
            .push(format!("the base branch's rulesets: {said}"));
    }
    if let Some(said) = rules.protection_error {
        policy
            .unreadable
            .push(format!("classic branch protection: {said}"));
    }
    if policy.code_owners {
        match code_owned(hub, owner, name, number, base, &mut policy.unreadable).await {
            Ok(owned) => policy.owned = owned,
            Err(error) => policy
                .unreadable
                .push(format!("the code owners: {}", said(&error))),
        }
    }
    Ok(policy)
}

const CODEOWNERS_QUERY: &str = "query CodeOwners($owner: String!, $name: String!, \
    $github: String!, $root: String!, $docs: String!) {
    repository(owner: $owner, name: $name) {
        github: object(expression: $github) { ... on Blob { text } }
        root: object(expression: $root) { ... on Blob { text } }
        docs: object(expression: $docs) { ... on Blob { text } }
    }
}";

const FILES_QUERY: &str = "query PullRequestFiles($owner: String!, $name: String!, \
    $number: Int!, $after: String) {
    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
        files(first: 100, after: $after) { nodes { path } pageInfo { hasNextPage endCursor } }
    } }
}";

/// The pull request's changed paths the base branch's CODEOWNERS gives to owners, grouped
/// by rule, with their teams' members where readable (else noted in `unreadable`).
async fn code_owned(
    hub: &dyn Hub,
    owner: &str,
    name: &str,
    number: u64,
    base: &str,
    unreadable: &mut Vec<String>,
) -> Result<Vec<OwnedPaths>> {
    let mut owned = owned_paths(hub, owner, name, number, base).await?;
    let mut teams: BTreeMap<String, Option<Vec<String>>> = BTreeMap::new();
    for owner in owned.iter_mut().flat_map(|o| o.owners.iter_mut()) {
        let Reviewer::Team { org, slug } = &owner.reviewer else {
            continue;
        };
        let key = owner.reviewer.name().to_ascii_lowercase();
        let members = match teams.get(&key) {
            Some(members) => members.clone(),
            None => {
                let members = match team_members(hub, org, slug).await {
                    Ok(members) => Some(members),
                    Err(error) => {
                        unreadable.push(format!("@{org}/{slug}'s members: {}", said(&error)));
                        None
                    }
                };
                teams.insert(key, members.clone());
                members
            }
        };
        owner.members = members;
    }
    Ok(owned)
}

/// The rules of the CODEOWNERS at `revision`, or none when it has no such file.
async fn codeowners(
    hub: &dyn Hub,
    owner: &str,
    name: &str,
    revision: &str,
) -> Result<Option<Vec<Rule>>> {
    let reply = hub
        .graphql(
            CODEOWNERS_QUERY,
            json!({
                "owner": owner,
                "name": name,
                "github": format!("{revision}:.github/CODEOWNERS"),
                "root": format!("{revision}:CODEOWNERS"),
                "docs": format!("{revision}:docs/CODEOWNERS"),
            }),
        )
        .await?;
    let repository = &reply.data["repository"];
    if !repository.is_object() {
        bail!("{}", first_error(&reply, "GitHub didn't answer"));
    }
    // GitHub uses the first of these it finds.
    Ok(["github", "root", "docs"]
        .iter()
        .find_map(|key| repository[key]["text"].as_str())
        .map(parse_codeowners))
}

/// Everyone the CODEOWNERS of `slug`'s default branch names, each once, or none when it has no
/// such file. Owners given by email are left out, as in [`parse_codeowners`].
pub(crate) async fn all_owners(hub: &dyn Hub, slug: &str) -> Result<Option<Vec<Reviewer>>> {
    let (owner, name) = slug
        .split_once('/')
        .context("expected a GitHub owner/repo")?;
    let Some(rules) = codeowners(hub, owner, name, "HEAD").await? else {
        return Ok(None);
    };
    let mut owners: Vec<Reviewer> = Vec::new();
    for reviewer in rules.into_iter().flat_map(|rule| rule.owners) {
        if !owners.iter().any(|known| known.is(&reviewer)) {
            owners.push(reviewer);
        }
    }
    Ok(Some(owners))
}

/// [`code_owned`], without the teams' members.
pub(super) async fn owned_paths(
    hub: &dyn Hub,
    owner: &str,
    name: &str,
    number: u64,
    base: &str,
) -> Result<Vec<OwnedPaths>> {
    let Some(rules) = codeowners(hub, owner, name, base).await? else {
        return Ok(Vec::new());
    };
    let mut owned: Vec<OwnedPaths> = Vec::new();
    for path in changed_files(hub, owner, name, number).await? {
        let Some(rule) = rules.iter().rev().find(|rule| rule.matches(&path)) else {
            continue;
        };
        if rule.owners.is_empty() || owned.iter().any(|o| o.pattern == rule.pattern) {
            continue;
        }
        owned.push(OwnedPaths {
            pattern: rule.pattern.clone(),
            owners: rule
                .owners
                .iter()
                .map(|reviewer| Owner {
                    reviewer: reviewer.clone(),
                    members: None,
                })
                .collect(),
        });
    }
    Ok(owned)
}

pub(super) fn first_error(reply: &Reply, otherwise: &str) -> String {
    reply
        .errors
        .first()
        .map_or_else(|| otherwise.to_owned(), |e| e.message.clone())
}

/// The pull request's changed paths (up to 3,000, as GitHub lists them).
async fn changed_files(hub: &dyn Hub, owner: &str, name: &str, number: u64) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..30 {
        let reply = hub
            .graphql(
                FILES_QUERY,
                json!({ "owner": owner, "name": name, "number": number, "after": after }),
            )
            .await?;
        let files = &reply.data["repository"]["pullRequest"]["files"];
        let Some(nodes) = files["nodes"].as_array() else {
            bail!(
                "{}",
                first_error(&reply, "GitHub didn't list the changed files")
            );
        };
        paths.extend(
            nodes
                .iter()
                .filter_map(|node| node["path"].as_str().map(str::to_owned)),
        );
        if files["pageInfo"]["hasNextPage"] != true {
            break;
        }
        after = files["pageInfo"]["endCursor"].as_str().map(str::to_owned);
    }
    Ok(paths)
}

/// Pull request `number`'s changed paths, and the code owners the base branch's CODEOWNERS
/// gives them to: logins, a team's members where readable (else the team's `org/slug`).
/// Owners are left out when CODEOWNERS can't be read. For choosing a reviewer (#1127).
pub(crate) async fn changed_paths_and_owners(
    hub: &dyn Hub,
    slug: &str,
    number: u64,
    base: &str,
) -> Result<(Vec<String>, Vec<String>)> {
    let (owner, name) = slug
        .split_once('/')
        .context("expected a GitHub owner/repo")?;
    let paths = changed_files(hub, owner, name, number).await?;
    let mut unreadable = Vec::new();
    let owned = code_owned(hub, owner, name, number, base, &mut unreadable)
        .await
        .unwrap_or_default();
    let mut owners: Vec<String> = Vec::new();
    for owner in owned.iter().flat_map(|o| &o.owners) {
        let names = match (&owner.reviewer, &owner.members) {
            (Reviewer::Team { .. }, Some(members)) => members.clone(),
            (reviewer, _) => vec![reviewer.name()],
        };
        for name in names {
            if !owners.iter().any(|known| same(known, &name)) {
                owners.push(name);
            }
        }
    }
    Ok((paths, owners))
}

pub(crate) async fn team_members(hub: &dyn Hub, org: &str, slug: &str) -> Result<Vec<String>> {
    if !name_ok(org) || !name_ok(slug) {
        bail!("@{org}/{slug} isn't a GitHub team");
    }
    let members = hub
        .get(&format!("orgs/{org}/teams/{slug}/members?per_page=100"))
        .await?;
    Ok(members
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|member| member["login"].as_str().map(str::to_owned))
        .collect())
}

const REVIEWS_QUERY: &str = "query PullRequestApprovals($owner: String!, $name: String!, \
    $number: Int!) {
    viewer { login }
    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
        reviewDecision author { login }
        commits(last: 1) { nodes { commit { oid
            committer { user { login } } author { user { login } }
        } } }
        latestOpinionatedReviews(first: 100, writersOnly: true) { nodes {
            state author { login } commit { oid }
        } }
        reviewRequests(first: 100) { nodes { asCodeOwner requestedReviewer {
            __typename ... on User { login } ... on Team { slug organization { login } }
        } } }
    } }
}";

/// Pull request `number`'s review decision, latest reviews and review requests.
pub(crate) async fn read_reviews(hub: &dyn Hub, slug: &str, number: u64) -> Result<PullReviews> {
    let (owner, name) = slug
        .split_once('/')
        .context("expected a GitHub owner/repo")?;
    let reply = hub
        .graphql(
            REVIEWS_QUERY,
            json!({ "owner": owner, "name": name, "number": number }),
        )
        .await?;
    let pr = &reply.data["repository"]["pullRequest"];
    if !pr.is_object() {
        bail!(
            "{}",
            first_error(&reply, &format!("GitHub has no pull request #{number}"))
        );
    }
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let head = &pr["commits"]["nodes"][0]["commit"];
    let reviews = pr["latestOpinionatedReviews"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|review| {
            Some(LatestReview {
                login: text(&review["author"]["login"])?,
                state: text(&review["state"])?,
                commit: text(&review["commit"]["oid"]),
            })
        })
        .collect();
    let requested = pr["reviewRequests"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|request| {
            let reviewer = &request["requestedReviewer"];
            match reviewer["__typename"].as_str()? {
                "User" => Some(Reviewer::User(text(&reviewer["login"])?)),
                "Team" => Some(Reviewer::Team {
                    org: text(&reviewer["organization"]["login"])?,
                    slug: text(&reviewer["slug"])?,
                }),
                _ => None,
            }
        })
        .collect();
    Ok(PullReviews {
        decision: text(&pr["reviewDecision"]),
        author: text(&pr["author"]["login"]),
        viewer: text(&reply.data["viewer"]["login"]),
        head_committer: text(&head["committer"]["user"]["login"])
            .filter(|login| login != "web-flow")
            .or_else(|| text(&head["author"]["user"]["login"])),
        reviews,
        requested,
    })
}

/// Asks GitHub to request `reviewer`'s review of pull request `number` of `slug`.
pub(crate) async fn request(
    hub: &dyn Hub,
    slug: &str,
    number: u64,
    reviewer: &Reviewer,
) -> Result<()> {
    let body = match reviewer {
        Reviewer::User(login) if crate::github::login_ok(login) => json!({ "reviewers": [login] }),
        Reviewer::Team { org, slug: team } if name_ok(org) && name_ok(team) => {
            if !org.eq_ignore_ascii_case(slug.split('/').next().unwrap_or_default()) {
                bail!("the team isn't in the repository's organization");
            }
            json!({ "team_reviewers": [team] })
        }
        _ => bail!("not a GitHub login or team"),
    };
    hub.post(
        &format!("repos/{slug}/pulls/{number}/requested_reviewers"),
        body,
    )
    .await
}

/// A CODEOWNERS rule: a pattern and its owners.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Rule {
    pattern: String,
    owners: Vec<Reviewer>,
}

/// The rules of CODEOWNERS `text`, in order (the last matching rule wins). Owners given by
/// email are left out: GitHub can't be asked for them by name here.
fn parse_codeowners(text: &str) -> Vec<Rule> {
    text.lines()
        .filter_map(|line| {
            let line = without_comment(line);
            let mut words = line.split_whitespace();
            let pattern = words.next()?.to_owned();
            let owners = words
                .filter_map(|word| word.strip_prefix('@'))
                .map(|owner| match owner.split_once('/') {
                    Some((org, slug)) => Reviewer::Team {
                        org: org.to_owned(),
                        slug: slug.to_owned(),
                    },
                    None => Reviewer::User(owner.to_owned()),
                })
                .collect();
            Some(Rule { pattern, owners })
        })
        .collect()
}

/// `line` up to a `#` that starts it or follows a space: the rest is a comment.
fn without_comment(line: &str) -> &str {
    let mut previous = ' ';
    for (i, c) in line.char_indices() {
        if c == '#' && previous.is_whitespace() {
            return &line[..i];
        }
        previous = c;
    }
    line
}

impl Rule {
    /// Whether the rule's pattern matches changed file `path`, as GitHub matches
    /// CODEOWNERS patterns: like gitignore, except that a pattern ending in a wildcard
    /// (`docs/*`) doesn't reach into subdirectories.
    fn matches(&self, path: &str) -> bool {
        let dir_only = self.pattern.ends_with('/');
        let pattern = self.pattern.trim_end_matches('/');
        let anchored = pattern.contains('/');
        let pattern = pattern.trim_start_matches('/');
        if pattern.is_empty() {
            return false;
        }
        let pattern: Vec<&str> = pattern.split('/').collect();
        let parts: Vec<&str> = path.split('/').collect();
        let last = pattern.last().copied().unwrap_or_default();
        let subtree = dir_only || !last.contains(['*', '?']);
        let starts = if anchored { 0..1 } else { 0..parts.len() };
        starts.into_iter().any(|start| {
            // A match of a leading part of the path is a directory the file is in.
            (start + 1..=parts.len()).any(|end| {
                let whole = end == parts.len();
                (if whole { !dir_only } else { subtree })
                    && glob_parts(&pattern, &parts[start..end])
            })
        })
    }
}

/// Whether CODEOWNERS-style `pattern` matches changed file `path` (see [`Rule::matches`]).
pub(crate) fn path_matches(pattern: &str, path: &str) -> bool {
    Rule {
        pattern: pattern.to_owned(),
        owners: Vec::new(),
    }
    .matches(path)
}

/// Whether path components `parts` match pattern components `pattern`, where `**` matches
/// any number of components.
fn glob_parts(pattern: &[&str], parts: &[&str]) -> bool {
    match pattern.split_first() {
        None => parts.is_empty(),
        Some((&"**", rest)) => (0..=parts.len()).any(|skip| glob_parts(rest, &parts[skip..])),
        Some((first, rest)) => parts
            .split_first()
            .is_some_and(|(part, more)| glob(first, part) && glob_parts(rest, more)),
    }
}

/// Whether `name` matches `pattern`, where `*` matches any characters and `?` one.
fn glob(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut pi, mut ni) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ni));
            pi += 1;
        } else if let Some((at, from)) = star {
            pi = at + 1;
            ni = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::tracker::GqlError;

    /// A fake GitHub: REST answers by endpoint (an `Err` answer fails with its message),
    /// GraphQL answers by operation, and the calls it got.
    #[derive(Default)]
    struct FakeHub {
        rest: BTreeMap<String, std::result::Result<Value, String>>,
        graphql: BTreeMap<String, Value>,
        posts: Mutex<Vec<(String, Value)>>,
        refuse: Vec<String>,
    }

    #[async_trait]
    impl Hub for FakeHub {
        async fn get(&self, endpoint: &str) -> Result<Value> {
            match self.rest.get(endpoint) {
                Some(Ok(answer)) => Ok(answer.clone()),
                Some(Err(message)) => bail!("GET {endpoint}: {message}"),
                None => bail!("GET {endpoint}: Not Found (HTTP 404)"),
            }
        }

        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            let op = query.split_whitespace().nth(1).unwrap();
            let op = op.split('(').next().unwrap();
            let data = self.graphql.get(op).cloned();
            Ok(match data {
                Some(data) if op == "PullRequestFiles" => {
                    // Two pages: the cursor picks one.
                    let page = if variables["after"].is_null() {
                        "1"
                    } else {
                        "2"
                    };
                    Reply {
                        data: data[page].clone(),
                        errors: Vec::new(),
                        retry_after: None,
                    }
                }
                Some(data) => Reply {
                    data,
                    errors: Vec::new(),
                    retry_after: None,
                },
                None => Reply {
                    data: Value::Null,
                    errors: vec![GqlError {
                        message: format!("no {op} here"),
                        ..GqlError::default()
                    }],
                    retry_after: None,
                },
            })
        }

        async fn post(&self, endpoint: &str, body: Value) -> Result<()> {
            let who = body.to_string();
            if self.refuse.iter().any(|login| who.contains(login.as_str())) {
                bail!("Reviews may only be requested from collaborators");
            }
            self.posts.lock().unwrap().push((endpoint.to_owned(), body));
            Ok(())
        }
    }

    const HEAD: &str = "c2";
    const OLD: &str = "c1";

    fn review(login: &str, state: &str, commit: &str) -> LatestReview {
        LatestReview {
            login: login.to_owned(),
            state: state.to_owned(),
            commit: Some(commit.to_owned()),
        }
    }

    fn user(login: &str) -> Owner {
        Owner {
            reviewer: Reviewer::User(login.to_owned()),
            members: None,
        }
    }

    fn owned(pattern: &str, owners: Vec<Owner>) -> OwnedPaths {
        OwnedPaths {
            pattern: pattern.to_owned(),
            owners,
        }
    }

    fn reviews(decision: Option<&str>, reviews: Vec<LatestReview>) -> PullReviews {
        PullReviews {
            decision: decision.map(str::to_owned),
            author: Some("worker".to_owned()),
            viewer: Some("worker".to_owned()),
            head_committer: Some("dave".to_owned()),
            reviews,
            requested: Vec::new(),
        }
    }

    /// A repository whose base branch `main` has rulesets and classic protection, and a
    /// CODEOWNERS giving `src/` to two users and `docs/` to a team.
    fn protected_repo() -> FakeHub {
        let mut hub = FakeHub::default();
        hub.rest.insert(
            "repos/acme/app/rules/branches/main".into(),
            Ok(json!([
                {"type": "required_signatures"},
                {"type": "pull_request", "parameters": {
                    "required_approving_review_count": 1,
                    "require_code_owner_review": true,
                    "require_last_push_approval": false,
                    "dismiss_stale_reviews_on_push": false,
                }},
            ])),
        );
        hub.rest.insert(
            "repos/acme/app/branches/main/protection".into(),
            Ok(json!({"required_pull_request_reviews": {
                "required_approving_review_count": 2,
                "require_code_owner_reviews": false,
                "require_last_push_approval": true,
                "dismiss_stale_reviews": true,
            }})),
        );
        hub.graphql.insert(
            "CodeOwners".into(),
            json!({"repository": {"github": null, "root": {"text": concat!(
                "# Owners\n",
                "*       @acme/everyone\n",
                "src/    @alice @bob  # the code\n",
                "/docs/  @acme/writers docs@example.com\n",
                "*.lock\n",
            )}, "docs": null}}),
        );
        hub.graphql.insert(
            "PullRequestFiles".into(),
            json!({
                "1": {"repository": {"pullRequest": {"files": {
                    "nodes": [{"path": "src/lib.rs"}, {"path": "Cargo.lock"}],
                    "pageInfo": {"hasNextPage": true, "endCursor": "2"},
                }}}},
                "2": {"repository": {"pullRequest": {"files": {
                    "nodes": [{"path": "docs/guide/intro.md"}, {"path": "src/main.rs"}],
                    "pageInfo": {"hasNextPage": false, "endCursor": null},
                }}}},
            }),
        );
        hub.rest.insert(
            "orgs/acme/teams/writers/members?per_page=100".into(),
            Ok(json!([{"login": "carol"}, {"login": "erin"}])),
        );
        hub
    }

    #[tokio::test]
    async fn rulesets_and_branch_protection_read_into_what_is_needed() {
        let hub = protected_repo();
        let policy = read_policy(&hub, "acme/app", 7, "main").await.unwrap();
        // The stricter of the two: two approvals, code owners, last push, stale dismissal.
        assert_eq!(policy.required, 2);
        assert!(policy.code_owners && policy.last_push && policy.dismiss_stale);
        assert!(policy.unreadable.is_empty(), "{:?}", policy.unreadable);
        // Unprotected by classic protection: the rulesets alone.
        let mut hub = protected_repo();
        hub.rest.insert(
            "repos/acme/app/branches/main/protection".into(),
            Err("Branch not protected (HTTP 404)".into()),
        );
        let policy = read_policy(&hub, "acme/app", 7, "main").await.unwrap();
        assert_eq!(policy.required, 1);
        assert!(policy.code_owners && !policy.last_push && !policy.dismiss_stale);
        assert!(policy.unreadable.is_empty());
        // A branch name is escaped in the endpoint.
        assert_eq!(branch_path("release/1.0+x"), "release/1.0%2Bx");
    }

    /// #4783: a repository's owners are everyone its CODEOWNERS names, each once, without the
    /// ones it gives by email.
    #[tokio::test]
    async fn all_owners_of_a_repository_are_read_once_each_without_email_entries() {
        let team = |slug: &str| Reviewer::Team {
            org: "acme".into(),
            slug: slug.into(),
        };
        let owners = all_owners(&protected_repo(), "acme/app").await.unwrap();
        assert_eq!(
            owners.unwrap(),
            [
                team("everyone"),
                Reviewer::User("alice".into()),
                Reviewer::User("bob".into()),
                team("writers"),
            ]
        );
    }

    #[tokio::test]
    async fn code_owners_are_read_per_changed_path_with_a_team_resolved_to_its_members() {
        let hub = protected_repo();
        let policy = read_policy(&hub, "acme/app", 7, "main").await.unwrap();
        // Last matching rule wins; `*.lock` has no owner; the email owner is left out.
        assert_eq!(
            policy.owned,
            [
                owned("src/", vec![user("alice"), user("bob")]),
                owned(
                    "/docs/",
                    vec![Owner {
                        reviewer: Reviewer::Team {
                            org: "acme".into(),
                            slug: "writers".into(),
                        },
                        members: Some(vec!["carol".into(), "erin".into()]),
                    }],
                ),
            ]
        );
        // A team member's approval covers the team's paths.
        let approvals = work_out(
            &policy,
            &reviews(None, vec![review("carol", "APPROVED", HEAD)]),
            HEAD,
            None,
            &BTreeMap::new(),
        );
        assert_eq!(approvals.paths[1].approved_by.as_deref(), Some("carol"));
        assert_eq!(approvals.paths[0].approved_by, None);
        assert_eq!(approvals.paths[0].owners, ["alice", "bob"]);
        assert_eq!(approvals.paths[1].owners, ["acme/writers"]);
        // A team whose members this account can't read: noted, and its paths wait for GitHub.
        let mut hub = protected_repo();
        hub.rest.insert(
            "orgs/acme/teams/writers/members?per_page=100".into(),
            Err("Not Found (HTTP 404)".into()),
        );
        let policy = read_policy(&hub, "acme/app", 7, "main").await.unwrap();
        assert_eq!(policy.owned[1].owners[0].members, None);
        let unreadable = "@acme/writers's members: GET orgs/acme/teams/writers/\
                          members?per_page=100: Not Found (HTTP 404)";
        assert_eq!(policy.unreadable, [unreadable]);
    }

    #[test]
    fn codeowners_patterns_match_as_github_matches_them() {
        let rule = |pattern: &str| Rule {
            pattern: pattern.to_owned(),
            owners: Vec::new(),
        };
        for (pattern, path, matches) in [
            ("*", "src/lib.rs", true),
            ("*.js", "web/app.js", true),
            ("*.js", "web/app.rs", false),
            ("src/", "src/a/b.rs", true),
            ("src/", "lib/src/a.rs", true),
            ("src/", "src", false),
            ("/src/", "lib/src/a.rs", false),
            ("docs/*", "docs/intro.md", true),
            ("docs/*", "docs/guide/intro.md", false),
            ("docs/**", "docs/guide/intro.md", true),
            ("**/logs", "a/b/logs/today.txt", true),
            ("/build/logs/", "build/logs/x.log", true),
            ("apps/github", "apps/github/x.rs", true),
            ("apps/github", "lib/apps/github/x.rs", false),
            ("README.md", "sub/README.md", true),
            ("?.md", "a.md", true),
            ("?.md", "ab.md", false),
        ] {
            assert_eq!(rule(pattern).matches(path), matches, "{pattern} {path}");
        }
        assert_eq!(without_comment("src/ @a # owners"), "src/ @a ");
        assert_eq!(without_comment("# all"), "");
        assert_eq!(without_comment("a#b @x"), "a#b @x");
    }

    #[test]
    fn approvals_on_an_earlier_head_are_stale_after_a_push() {
        let policy = Policy {
            required: 2,
            dismiss_stale: true,
            ..Policy::default()
        };
        let pull = reviews(
            Some("REVIEW_REQUIRED"),
            vec![
                review("alice", "APPROVED", OLD),
                review("bob", "DISMISSED", OLD),
                review("carol", "APPROVED", HEAD),
                review("worker", "APPROVED", HEAD),
            ],
        );
        let approvals = work_out(&policy, &pull, HEAD, None, &BTreeMap::new());
        // The author's own approval doesn't count.
        assert_eq!(approvals.approved, ["carol"]);
        assert_eq!(approvals.stale, ["alice", "bob"]);
        assert!(!approvals.ready);
        assert_eq!(
            approvals.missing(),
            ["1 of 2 approving reviews still needed"]
        );
        assert_eq!(
            approvals.summary(0),
            "Approvals: 1 of 2 · stale after a push: @alice, @bob"
        );
        // Without dismissal on push, an earlier head's approval still counts.
        let policy = Policy {
            dismiss_stale: false,
            ..policy
        };
        let approvals = work_out(&policy, &pull, HEAD, None, &BTreeMap::new());
        assert_eq!(approvals.approved, ["alice", "carol"]);
        assert_eq!(approvals.stale, ["bob"]);
    }

    #[test]
    fn the_last_push_needs_an_approval_from_someone_other_than_its_pusher() {
        let policy = Policy {
            required: 1,
            last_push: true,
            ..Policy::default()
        };
        let pushed_by_dave = reviews(None, vec![review("dave", "APPROVED", HEAD)]);
        let none = BTreeMap::new();
        let approvals = work_out(&policy, &pushed_by_dave, HEAD, Some("dave"), &none);
        assert_eq!(
            approvals.last_push,
            Some(LastPush {
                pusher: "dave".into(),
                approved: false,
                asked_again: Vec::new(),
            })
        );
        assert!(!approvals.ready);
        assert_eq!(
            approvals.missing(),
            ["an approval of the last push from someone other than @dave"]
        );
        assert!(
            approvals
                .summary(0)
                .ends_with("last push by @dave: needs someone else's approval")
        );
        // Someone else's approval of the head meets it; one of an earlier head doesn't.
        let mut others = pushed_by_dave.clone();
        others.reviews.push(review("alice", "APPROVED", OLD));
        assert!(!work_out(&policy, &others, HEAD, Some("dave"), &BTreeMap::new()).ready);
        others.reviews.push(review("bob", "APPROVED", HEAD));
        let approvals = work_out(&policy, &others, HEAD, Some("dave"), &BTreeMap::new());
        assert!(approvals.ready && approvals.missing().is_empty());
        // Without the rule, no last-push approval is asked.
        let policy = Policy {
            last_push: false,
            ..policy
        };
        let approvals = work_out(&policy, &pushed_by_dave, HEAD, Some("dave"), &none);
        assert_eq!(approvals.last_push, None);
        assert!(approvals.ready);
    }

    #[tokio::test]
    async fn reviews_are_requested_from_code_owners_and_reviewers_never_the_author_or_pusher() {
        let policy = Policy {
            required: 1,
            code_owners: true,
            owned: vec![
                owned("src/", vec![user("alice"), user("worker"), user("dave")]),
                owned(
                    "web/",
                    vec![Owner {
                        reviewer: Reviewer::Team {
                            org: "acme".into(),
                            slug: "web".into(),
                        },
                        members: Some(vec!["frank".into()]),
                    }],
                ),
                owned("docs/", vec![user("carol")]),
            ],
            ..Policy::default()
        };
        let mut pull = reviews(
            Some("REVIEW_REQUIRED"),
            vec![review("carol", "APPROVED", HEAD)],
        );
        pull.requested = vec![Reviewer::User("bob".into())];
        let approvals = work_out(&policy, &pull, HEAD, Some("dave"), &BTreeMap::new());
        let reviewers: Vec<String> = ["bob", "erin", "worker", "Dave", "carol", "erin"]
            .map(str::to_owned)
            .into();
        let asking = to_ask(&policy, &pull, &approvals, &reviewers, Some("dave"));
        // Not the author (worker) or the last pusher (dave), not bob (requested already),
        // not carol (who approved), and erin once.
        assert_eq!(
            asking,
            [
                Reviewer::User("alice".into()),
                Reviewer::Team {
                    org: "acme".into(),
                    slug: "web".into(),
                },
                Reviewer::User("erin".into()),
            ]
        );
        // Asking: users by login, teams by slug; a refusal comes back in GitHub's words.
        let hub = FakeHub {
            refuse: vec!["erin".into()],
            ..FakeHub::default()
        };
        for reviewer in &asking[..2] {
            request(&hub, "acme/app", 7, reviewer).await.unwrap();
        }
        let refused = request(&hub, "acme/app", 7, &asking[2]).await.unwrap_err();
        assert!(format!("{refused}").contains("only be requested from collaborators"));
        let other_org = Reviewer::Team {
            org: "elsewhere".into(),
            slug: "web".into(),
        };
        assert!(request(&hub, "acme/app", 7, &other_org).await.is_err());
        assert_eq!(
            *hub.posts.lock().unwrap(),
            [
                (
                    "repos/acme/app/pulls/7/requested_reviewers".to_owned(),
                    json!({"reviewers": ["alice"]})
                ),
                (
                    "repos/acme/app/pulls/7/requested_reviewers".to_owned(),
                    json!({"team_reviewers": ["web"]})
                ),
            ]
        );
        // The card says who was asked, and when.
        let asked = BTreeMap::from([("alice".to_owned(), 0), ("acme/web".to_owned(), 60_000)]);
        let approvals = work_out(&policy, &pull, HEAD, Some("dave"), &asked);
        assert_eq!(
            approvals.summary(12 * 60_000),
            "Approvals: 1 of 1 · src/: needs @alice or @worker or @dave (asked 12 min ago) · \
             web/: needs @acme/web (asked 11 min ago) · docs/: ✓ @carol"
        );
        // Once GitHub approves it, no one more is asked.
        pull.decision = Some("APPROVED".into());
        let approvals = work_out(&policy, &pull, HEAD, Some("dave"), &asked);
        assert!(approvals.ready);
        assert!(to_ask(&policy, &pull, &approvals, &reviewers, Some("dave")).is_empty());
    }

    #[test]
    fn readiness_needs_the_approvals_the_policy_requires() {
        let policy = Policy {
            required: 1,
            code_owners: true,
            owned: vec![owned("src/", vec![user("alice")])],
            ..Policy::default()
        };
        let ready = |decision: Option<&str>, approvers: &[&str]| {
            let pull = reviews(
                decision,
                approvers
                    .iter()
                    .map(|login| review(login, "APPROVED", HEAD))
                    .collect(),
            );
            work_out(&policy, &pull, HEAD, None, &BTreeMap::new()).ready
        };
        assert!(!ready(Some("REVIEW_REQUIRED"), &[]));
        assert!(
            !ready(Some("REVIEW_REQUIRED"), &["bob"]),
            "not the code owner"
        );
        assert!(!ready(Some("CHANGES_REQUESTED"), &["alice"]));
        assert!(ready(Some("APPROVED"), &["alice"]));
        // Without a decision, what the readable policy requires decides.
        assert!(!ready(None, &["bob"]));
        assert!(ready(None, &["alice"]));
        let missing = work_out(
            &policy,
            &reviews(Some("REVIEW_REQUIRED"), Vec::new()),
            HEAD,
            None,
            &BTreeMap::new(),
        )
        .missing();
        assert_eq!(
            missing,
            [
                "1 of 1 approving reviews still needed",
                "code owners (@alice) must approve src/",
            ]
        );
        // No review required: ready, and the card says so.
        let none = work_out(
            &Policy::default(),
            &reviews(None, Vec::new()),
            HEAD,
            None,
            &BTreeMap::new(),
        );
        assert!(none.ready);
        assert_eq!(none.summary(0), "Approvals: none required");
    }

    #[tokio::test]
    async fn an_unreadable_policy_falls_back_to_the_review_decision() {
        // This account can read neither the rulesets nor the protection.
        let mut hub = FakeHub::default();
        hub.rest.insert(
            "repos/acme/app/rules/branches/main".into(),
            Err("Resource not accessible by integration (HTTP 403)".into()),
        );
        let policy = read_policy(&hub, "acme/app", 7, "main").await.unwrap();
        assert_eq!(policy.required, 0);
        assert_eq!(policy.unreadable.len(), 2, "{:?}", policy.unreadable);
        assert!(policy.unreadable[0].starts_with("the base branch's rulesets: "));
        assert!(policy.unreadable[1].starts_with("classic branch protection: "));
        let decide = |decision: Option<&str>| {
            work_out(
                &policy,
                &reviews(decision, Vec::new()),
                HEAD,
                None,
                &BTreeMap::new(),
            )
        };
        let waiting = decide(Some("REVIEW_REQUIRED"));
        assert!(!waiting.ready);
        assert_eq!(waiting.missing(), ["the approvals GitHub requires"]);
        assert!(
            waiting
                .summary(0)
                .starts_with("Approvals: 0, GitHub requires more · couldn't read the base")
        );
        assert_eq!(
            decide(Some("CHANGES_REQUESTED")).missing(),
            ["the reviewers who requested changes"]
        );
        assert!(decide(Some("APPROVED")).ready);
        assert!(decide(None).ready);
        // So does a policy that couldn't be read at all.
        let policy = Policy::unreadable("the approval policy: gh failed");
        let pull = reviews(Some("REVIEW_REQUIRED"), Vec::new());
        assert!(!work_out(&policy, &pull, HEAD, None, &BTreeMap::new()).ready);
    }

    /// The need of `policy` and `pull` at [`HEAD`], which dave pushed.
    fn need(policy: &Policy, pull: &PullReviews) -> Option<ApprovalNeed> {
        let approvals = work_out(policy, pull, HEAD, Some("dave"), &BTreeMap::new());
        approval_need::need(policy, pull, &approvals, HEAD, Some("dave"))
    }

    /// The names of those whose approval `need` says counts, with the pull request's `facts`.
    fn who(need: &ApprovalNeed, facts: &approval_need::ApprovalFacts) -> Vec<String> {
        let needed = need.needed(facts, approval_need::ApprovalNeeded::default());
        needed.people.into_iter().map(|p| p.name).collect()
    }

    /// #4783: while the base branch only wants a number of approvals, how many are missing,
    /// the code owners of the changed files who can still give one, and the facts GitHub has,
    /// make the message that asks for it.
    #[tokio::test]
    async fn a_missing_number_of_approvals_names_the_changed_files_code_owners() {
        let policy = Policy {
            required: 2,
            ..Policy::default()
        };
        let pull = reviews(
            Some("REVIEW_REQUIRED"),
            vec![review("alice", "APPROVED", HEAD)],
        );
        let need = need(&policy, &pull).expect("an approval is missing");
        assert_eq!(need.approvals, Some(1));
        assert!(need.wants_owners() && !need.not_last_pusher);

        let mut hub = protected_repo();
        hub.graphql.insert(
            "PullRequestFacts".into(),
            json!({"repository": {"pullRequest": {
                "title": "Keep the cart", "additions": 60, "deletions": 15, "changedFiles": 3,
                "closingIssuesReferences": {"nodes": [
                    {"number": 12, "repository": {"nameWithOwner": "acme/app"}},
                    {"number": 3, "repository": {"nameWithOwner": "acme/web"}},
                ]},
                "files": {"pageInfo": {"hasNextPage": false}, "nodes": [
                    {"path": "src/cart/a.rs", "additions": 30, "deletions": 5},
                    {"path": "src/cart/b.rs", "additions": 10, "deletions": 0},
                    {"path": "docs/cart.md", "additions": 20, "deletions": 10},
                ]},
            }}}),
        );
        let facts = approval_need::read_facts(&hub, "acme/app", 7, Some("main"))
            .await
            .unwrap();
        let needed = need.needed(
            &facts,
            approval_need::ApprovalNeeded {
                number: 7,
                url: "https://github.com/acme/app/pull/7".into(),
                checks_required: true,
                ..Default::default()
            },
        );
        // alice approved this head already; the team is named, not its members.
        let people: Vec<(&str, bool)> = (needed.people.iter())
            .map(|p| (p.name.as_str(), p.team))
            .collect();
        assert_eq!(people, [("bob", false), ("acme/writers", true)]);
        assert_eq!(needed.title, "Keep the cart");
        let fixes: Vec<_> = (needed.fixes.iter())
            .map(|issue| (issue.repository.as_deref(), issue.number))
            .collect();
        assert_eq!(fixes, [(None, 12), (Some("acme/web"), 3)]);
        let size = needed.size.as_ref().unwrap();
        assert_eq!((size.files, size.added, size.removed), (3, 60, 15));
        assert_eq!(size.mostly.as_deref(), Some("src/cart/"));

        use crate::approval_messages::message;
        let message = message::Message {
            host: "github.com".into(),
            repository: "acme/app".into(),
            pulls: vec![needed.message()],
            ..message::sample()
        };
        let text = message::render(&message).unwrap().text;
        for said in ["Keep the cart", "bob", "acme/writers", "1 approval"] {
            assert!(text.contains(said), "{said}: {text}");
        }
    }

    /// #4783: a code owner's approval is still needed only for the folders no owner approved,
    /// from the owners whose approval counts: never the author, the last pusher or a bot.
    #[test]
    fn a_missing_code_owners_approval_names_the_folder_and_the_owners_who_count() {
        let team = Owner {
            reviewer: Reviewer::Team {
                org: "acme".into(),
                slug: "web".into(),
            },
            members: None,
        };
        let policy = Policy {
            required: 1,
            code_owners: true,
            owned: vec![
                owned(
                    "src/",
                    vec![
                        user("Worker"),
                        user("dave"),
                        user("alice"),
                        user("renovate[bot]"),
                        user("dependabot"),
                        team,
                    ],
                ),
                owned("docs/", vec![user("carol"), user("erin")]),
            ],
            ..Policy::default()
        };
        let pull = reviews(
            Some("REVIEW_REQUIRED"),
            vec![review("carol", "APPROVED", HEAD)],
        );
        let need = need(&policy, &pull).expect("an approval is missing");
        assert_eq!(need.approvals, None, "carol's approval is the one required");
        assert_eq!(need.folders, ["src/"]);
        assert_eq!(who(&need, &Default::default()), ["alice", "acme/web"]);
    }

    /// #4783: when the last push needs someone else's approval, those who approved an earlier
    /// head can give it, and the last pusher can't; an approval of the head settles it.
    #[test]
    fn a_missing_approval_of_the_last_push_can_come_from_who_approved_an_earlier_head() {
        let policy = Policy {
            required: 1,
            last_push: true,
            ..Policy::default()
        };
        let facts = approval_need::ApprovalFacts {
            owners: ["alice", "bob", "dave"]
                .map(|name| approval_need::ApprovalPerson {
                    name: name.into(),
                    ..Default::default()
                })
                .into(),
            ..Default::default()
        };
        let mut pull = reviews(
            Some("REVIEW_REQUIRED"),
            vec![review("alice", "APPROVED", OLD)],
        );
        let last = need(&policy, &pull).expect("an approval is missing");
        assert_eq!(last.approvals, None);
        assert!(last.not_last_pusher);
        assert_eq!(who(&last, &facts), ["alice", "bob"]);

        pull.reviews = vec![review("alice", "APPROVED", HEAD)];
        pull.decision = Some("APPROVED".into());
        assert_eq!(need(&policy, &pull), None);
    }

    /// #4783: a policy that can't be read leaves it to GitHub's decision, and one that asks
    /// for nobody else, or a reviewer who asks for changes, needs no approval asked for.
    #[test]
    fn without_a_readable_policy_only_githubs_review_required_needs_an_approval() {
        let policy = Policy::unreadable("the approval policy: gh failed");
        let decided = |decision| need(&policy, &reviews(decision, Vec::new()));
        let unknown = decided(Some("REVIEW_REQUIRED")).expect("GitHub wants an approval");
        assert_eq!(unknown.approvals, None);
        assert!(unknown.wants_owners() && !unknown.not_last_pusher);
        for decision in [None, Some("APPROVED"), Some("CHANGES_REQUESTED")] {
            assert_eq!(decided(decision), None, "{decision:?}");
        }
        let nobody = need(&Policy::default(), &reviews(None, Vec::new()));
        assert_eq!(nobody, None);
        let policy = Policy {
            required: 2,
            ..Policy::default()
        };
        let changes = reviews(
            Some("REVIEW_REQUIRED"),
            vec![review("bob", "CHANGES_REQUESTED", HEAD)],
        );
        assert_eq!(need(&policy, &changes), None);
    }

    #[tokio::test]
    async fn the_pull_requests_reviews_are_read_with_its_requests_and_head_pusher() {
        let mut hub = FakeHub::default();
        // Dave pressed Update branch: GitHub itself is the head's committer.
        hub.graphql.insert(
            "PullRequestApprovals".into(),
            json!({"repository": {"pullRequest": {"commits": {"nodes": [{"commit": {
                "committer": {"user": {"login": "web-flow"}},
                "author": {"user": {"login": "dave"}},
            }}]}}}}),
        );
        let updated = read_reviews(&hub, "acme/app", 7).await.unwrap();
        assert_eq!(updated.head_committer.as_deref(), Some("dave"));
        hub.graphql.insert(
            "PullRequestApprovals".into(),
            json!({"viewer": {"login": "worker"}, "repository": {"pullRequest": {
                "reviewDecision": "REVIEW_REQUIRED",
                "author": {"login": "worker"},
                "commits": {"nodes": [{"commit": {"oid": HEAD,
                    "committer": {"user": null}, "author": {"user": {"login": "dave"}}}}]},
                "latestOpinionatedReviews": {"nodes": [
                    {"state": "APPROVED", "author": {"login": "alice"}, "commit": {"oid": OLD}},
                    {"state": "CHANGES_REQUESTED", "author": null, "commit": null},
                ]},
                "reviewRequests": {"nodes": [
                    {"asCodeOwner": true, "requestedReviewer": {"__typename": "User", "login": "bob"}},
                    {"asCodeOwner": true, "requestedReviewer": {"__typename": "Team",
                        "slug": "web", "organization": {"login": "acme"}}},
                    {"asCodeOwner": false, "requestedReviewer": {"__typename": "Mannequin"}},
                ]},
            }}}),
        );
        let pull = read_reviews(&hub, "acme/app", 7).await.unwrap();
        assert_eq!(pull.decision.as_deref(), Some("REVIEW_REQUIRED"));
        assert_eq!(pull.viewer.as_deref(), Some("worker"));
        assert_eq!(pull.head_committer.as_deref(), Some("dave"));
        assert_eq!(pull.reviews, [review("alice", "APPROVED", OLD)]);
        assert_eq!(
            pull.requested,
            [
                Reviewer::User("bob".into()),
                Reviewer::Team {
                    org: "acme".into(),
                    slug: "web".into(),
                },
            ]
        );
        let missing = read_reviews(&FakeHub::default(), "acme/app", 7).await;
        assert!(format!("{:#}", missing.unwrap_err()).contains("no PullRequestApprovals here"));
    }

    /// A fake pull request for a step's [`Watch`]: its policy and reviews as GitHub reports
    /// them, and whose reviews the step requested (GitHub refuses erin).
    struct FakePull {
        policy: Policy,
        reviews: Mutex<PullReviews>,
        requested: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl crate::pulls::PullRequests for FakePull {
        async fn open(
            &self,
            _share: &str,
            _ask: &crate::pulls::PullRequestAsk,
            _issues: &[String],
            _asked: &crate::pulls::Asked,
        ) -> Result<crate::pulls::Opened> {
            bail!("not opened here")
        }

        async fn find(
            &self,
            _share: &str,
            _ask: &crate::pulls::PullRequestAsk,
        ) -> Result<Option<crate::pulls::Opened>> {
            Ok(None)
        }

        async fn status(&self, _share: &str, _number: u64) -> Result<crate::pulls::Status> {
            bail!("no status here")
        }

        async fn request_reviews(
            &self,
            _share: &str,
            _number: u64,
            _logins: &[String],
        ) -> Vec<crate::pulls::Review> {
            Vec::new()
        }

        async fn approval_policy(
            &self,
            _share: &str,
            _number: u64,
            _base: &str,
        ) -> Result<Option<Policy>> {
            Ok(Some(self.policy.clone()))
        }

        async fn approval_reviews(&self, _share: &str, _number: u64) -> Result<PullReviews> {
            Ok(self.reviews.lock().unwrap().clone())
        }

        async fn request_review(
            &self,
            _share: &str,
            _number: u64,
            reviewer: &Reviewer,
        ) -> Result<()> {
            if reviewer.name() == "erin" {
                bail!("Reviews may only be requested from collaborators");
            }
            self.requested.lock().unwrap().push(reviewer.name());
            Ok(())
        }
    }

    /// #1208: when the base branch requires an approval of the most recent push, the step's
    /// own push after an approval (dismissed by that push, or still standing) asks those who
    /// approved to review the new push, once per head, says why once (for the pull request),
    /// and its card waits for a review of the new push. Someone else's push asks no one
    /// again.
    #[tokio::test]
    async fn a_push_after_an_approval_asks_its_approvers_again_and_says_why() {
        let fake = FakePull {
            policy: Policy {
                required: 1,
                last_push: true,
                ..Policy::default()
            },
            // alice and erin approved the head it opened; the step's push dismissed alice's
            // approval, and GitHub wants the new push approved.
            reviews: Mutex::new(reviews(
                Some("REVIEW_REQUIRED"),
                vec![
                    review("alice", "DISMISSED", OLD),
                    review("erin", "APPROVED", OLD),
                ],
            )),
            requested: Mutex::new(Vec::new()),
        };
        let mut watch = Watch::new(OLD, &[], 0);
        watch.pushed(HEAD);
        async fn poll(watch: &mut Watch, fake: &FakePull, head: &str) -> Approvals {
            let polled = watch.poll(fake, "app", 7, Some("main"), head, &[]).await;
            polled.unwrap()
        }
        let approvals = poll(&mut watch, &fake, HEAD).await;
        assert_eq!(*fake.requested.lock().unwrap(), ["alice"]);
        assert_eq!(
            approvals.missing(),
            ["a review of the new push from @alice"]
        );
        assert!(
            approvals.summary(0).ends_with(
                "last push by @worker: waits for a review of the new push from @alice · \
                 couldn't ask @erin: Reviews may only be requested from collaborators"
            ),
            "{}",
            approvals.summary(0)
        );
        assert_eq!(
            watch.take_notice().as_deref(),
            Some(
                "Proofkin pushed `c2` after @alice approved an earlier commit. The base branch \
                 requires an approval of the most recent push from someone other than the \
                 account that pushed it, so Proofkin asked @alice to review the new push; this \
                 pull request waits for that review."
            )
        );
        // Once per head: the next poll asks no one and says nothing more.
        let again = poll(&mut watch, &fake, HEAD).await;
        assert_eq!(*fake.requested.lock().unwrap(), ["alice"]);
        assert_eq!(watch.take_notice(), None);
        assert_eq!(again.missing(), approvals.missing());
        // alice's approval of the new push meets it.
        fake.reviews.lock().unwrap().reviews[0] = review("alice", "APPROVED", HEAD);
        let approved = poll(&mut watch, &fake, HEAD).await;
        assert!(
            approved
                .last_push
                .as_ref()
                .is_some_and(|push| push.approved)
        );
        // A head someone else pushed (dave) asks no one again.
        fake.reviews.lock().unwrap().reviews[0] = review("alice", "APPROVED", OLD);
        let theirs = poll(&mut watch, &fake, "c3").await;
        assert_eq!(*fake.requested.lock().unwrap(), ["alice"]);
        assert_eq!(watch.take_notice(), None);
        assert_eq!(
            theirs.missing(),
            ["an approval of the last push from someone other than @dave"]
        );
    }

    /// #1208: `proofkin doctor` reads whether a linked repository's base branch requires
    /// signed commits, by its rulesets or its classic branch protection.
    #[tokio::test]
    async fn signed_commits_are_required_by_rulesets_or_branch_protection() {
        // Its rulesets require them.
        let hub = protected_repo();
        assert!(signatures_required(&hub, "acme/app", "main").await.unwrap());
        // Classic protection requires them.
        let mut hub = protected_repo();
        hub.rest
            .insert("repos/acme/app/rules/branches/main".into(), Ok(json!([])));
        assert!(!signatures_required(&hub, "acme/app", "main").await.unwrap());
        hub.rest.insert(
            "repos/acme/app/branches/main/protection".into(),
            Ok(json!({"required_signatures": {"enabled": true}})),
        );
        assert!(signatures_required(&hub, "acme/app", "main").await.unwrap());
        // Neither: an unprotected branch without the rule.
        hub.rest.insert(
            "repos/acme/app/branches/main/protection".into(),
            Err("Branch not protected (HTTP 404)".into()),
        );
        assert!(!signatures_required(&hub, "acme/app", "main").await.unwrap());
        // Nothing readable: it can't say.
        assert!(
            signatures_required(&FakeHub::default(), "acme/app", "main")
                .await
                .is_err()
        );
    }
}
