//! The approval only someone else can give a pull request (#4783): whether the base branch's
//! policy still needs one, whose would count, and whether nothing else is missing. A pull
//! request step works it out on each look and reports it to its boss, with what the message
//! that asks for the approval says ([`crate::approval_messages::message`]). Nothing is sent to
//! anyone here.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Status;
use super::approvals::{Approvals, Hub, Owner, Policy, PullReviews, Reviewer};
use super::merge_rules::{CheckState, HeadCheck, MergeRules};
use crate::approval_messages::message;
use crate::protocol::Waiting;

/// The most people, folders and issues a report names.
const MAX_LISTED: usize = 50;
const MAX_TITLE_CHARS: usize = 300;
const MAX_DESCRIPTION_CHARS: usize = 4_000;
const MAX_NAME_CHARS: usize = 200;

/// Accounts of apps that GitHub can name without `[bot]`.
const BOTS: [&str; 6] = [
    "copilot",
    "copilot-pull-request-reviewer",
    "copilot-swe-agent",
    "dependabot",
    "github-actions",
    "renovate",
];

/// What a pull request step says of someone else's approval, as of its last look (see
/// [`crate::protocol::Progress::approval`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalReport {
    /// Only this approval is missing; none when none is, or when something else is too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed: Option<ApprovalNeeded>,
    /// Only an approval is missing, but what a message about it says couldn't be read, or
    /// whether a check or a deployment is missing too, or a deployment is, and why: the step
    /// reads it again on its next look. Or the boss watches the pull request alone, and doesn't look what it waits
    /// for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread: Option<String>,
    /// On Azure Repos, its branch's reviewer policies have the approvals they need (see
    /// [`Status::approved`]). On GitHub, [`crate::protocol::Progress::approvals`] says so.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved: bool,
}

/// The approval that alone keeps a pull request from merging, and the pull request's facts. Its
/// checks passed, or none is required, and it has no unresolved review comment. What it says is
/// untrusted: its host's text, redacted and cut.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalNeeded {
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub url: String,
    /// The head it needs the approval at.
    #[serde(default)]
    pub head: String,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// How many approvals are missing; none when the policy only says that one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvals: Option<u32>,
    /// The changed folders whose code owners must approve, as the owners file writes them;
    /// empty when anyone who may review it can.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// It must be someone other than the last pusher.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_last_pusher: bool,
    /// Who pushed the head, as far as the step knows: the account it pushes with, also when
    /// GitHub links the commit's e-mail to no account. It only leaves someone out of `people`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pusher: Option<String>,
    /// Who else is said to have pushed it, where its host and its step name others. Also someone
    /// no owners file names, as another login of theirs may be in it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_pushers: Vec<String>,
    /// Who opened it, when known: their approval never counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Whose approval still counts; empty when the repository names no one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<ApprovalPerson>,
    /// Who would be among `people`, were they not its author or its last pusher.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own: Vec<ApprovalPerson>,
    /// Who approved its head already. Also someone no owners file names, as with
    /// `other_pushers`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_by: Vec<String>,
    /// The base branch requires checks, and they passed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checks_required: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<FixedIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<ChangeSize>,
    /// The boss merges it once it is approved, not its owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub boss_merges: bool,
}

/// Someone whose approval counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalPerson {
    /// Their GitHub login or a team's `org/slug`; on Azure Repos their sign-in name, or a
    /// group's name.
    #[serde(default)]
    pub name: String,
    /// The name Azure DevOps shows for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown: Option<String>,
    /// It is a team or a group: any of its members can approve.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub team: bool,
}

/// An issue the pull request closes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedIssue {
    /// Its repository, when it isn't the pull request's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default)]
    pub number: u64,
}

/// How much a pull request changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSize {
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
    /// The deepest folder with more than half of the changed lines ("src/cart/").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mostly: Option<String>,
}

/// The approval a base branch's policy still needs, as far as a pull request's approvals say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalNeed {
    pub approvals: Option<u32>,
    pub folders: Vec<String>,
    pub not_last_pusher: bool,
    /// Whom the policy names: the owners of `folders`, or Azure Repos' reviewers.
    pub people: Vec<ApprovalPerson>,
    /// Whose approval doesn't count, or is there already.
    pub not: Vec<String>,
    /// Who of those approved already.
    pub approved_by: Vec<String>,
    /// Who pushed the head, when known.
    pub pusher: Option<String>,
    /// Who opened the pull request, when known.
    pub author: Option<String>,
}

/// What only a message about the approval needs to know of a pull request (see
/// [`super::PullRequests::approval_facts`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalFacts {
    pub title: Option<String>,
    pub fixes: Vec<FixedIssue>,
    pub size: Option<ChangeSize>,
    /// The code owners of all changed files, when asked for.
    pub owners: Vec<ApprovalPerson>,
    /// Who pushed last, when only this reading says so (Azure Repos).
    pub pusher: Option<String>,
}

impl ApprovalPerson {
    pub(crate) fn of(reviewer: &Reviewer) -> Self {
        Self {
            name: reviewer.name(),
            shown: None,
            team: matches!(reviewer, Reviewer::Team { .. }),
        }
    }

    /// What they are called where others read it: never the address that Azure Repos may name
    /// them by.
    pub(crate) fn label(&self) -> &str {
        let name = self.shown.as_deref().unwrap_or(&self.name);
        match name.split_once('@') {
            Some((local, _)) if crate::chat_actions::is_address(name) => local,
            _ => name,
        }
    }

    fn bot(&self) -> bool {
        let name = self.name.to_ascii_lowercase();
        !self.team && (name.ends_with("[bot]") || BOTS.contains(&name.as_str()))
    }
}

impl ApprovalNeeded {
    /// It with no more than a step's look says of a pull request, however much was sent: the
    /// boss takes a worker's report so, whose word is untrusted.
    pub(crate) fn bounded(self) -> Self {
        let name = |text: String| said(&text, MAX_NAME_CHARS);
        let folders = self.folders.into_iter().take(MAX_LISTED);
        let people = |people: Vec<ApprovalPerson>| {
            let people = people.into_iter().take(MAX_LISTED);
            people
                .map(|person| ApprovalPerson {
                    name: name(person.name),
                    shown: person.shown.map(name),
                    team: person.team,
                })
                .collect()
        };
        let fixes = self.fixes.into_iter().take(MAX_LISTED);
        Self {
            title: said(&self.title, MAX_TITLE_CHARS),
            description: said(&self.description, MAX_DESCRIPTION_CHARS),
            folders: folders.map(name).collect(),
            pusher: self.pusher.map(name),
            other_pushers: (self.other_pushers.into_iter().take(MAX_LISTED))
                .map(name)
                .collect(),
            author: self.author.map(name),
            people: people(self.people),
            own: people(self.own),
            approved_by: (self.approved_by.into_iter().take(MAX_LISTED))
                .map(name)
                .collect(),
            fixes: fixes
                .map(|issue| FixedIssue {
                    repository: issue.repository.map(name),
                    number: issue.number,
                })
                .collect(),
            size: self.size.map(|size| ChangeSize {
                mostly: size.mostly.map(name),
                ..size
            }),
            ..self
        }
    }

    /// The pull request's facts as the message that asks for the approval takes them. The boss
    /// adds what only it knows: who is on Teams, and the pull request this one builds on.
    pub fn message(&self) -> message::PullRequest {
        message::PullRequest {
            number: self.number,
            title: self.title.clone(),
            url: self.url.clone(),
            description: self.description.clone(),
            checks: Some(if self.checks_required {
                message::Checks::Passed
            } else {
                message::Checks::NoneRequired
            }),
            open_comments: Some(0),
            needs: Some(message::Needs {
                approvals: self.approvals,
                from: if self.folders.is_empty() {
                    message::Approver::Anyone
                } else {
                    message::Approver::CodeOwners(self.folders.clone())
                },
                not_last_pusher: self.not_last_pusher,
            }),
            people: self
                .people
                .iter()
                .map(|person| message::Person {
                    name: person.label().to_owned(),
                    user_id: None,
                    login: None,
                })
                .collect(),
            fixes: self
                .fixes
                .iter()
                .map(|issue| message::Issue {
                    repository: issue.repository.clone(),
                    number: issue.number,
                })
                .collect(),
            size: self.size.as_ref().map(|size| message::Size {
                files: size.files,
                added: size.added,
                removed: size.removed,
                mostly: size.mostly.clone(),
            }),
            builds_on: None,
            after_approval: Some(if self.boss_merges {
                message::AfterApproval::ProofkinMerges
            } else {
                message::AfterApproval::OwnerMerges
            }),
        }
    }
}

/// `text` from the pull request's host, redacted, at most `max` characters.
fn said(text: &str, max: usize) -> String {
    /// How far past `max` it is read: a secret that starts before `max` is seen whole.
    const PAST: usize = 10_000;
    let text = crate::redact::redact(first(text, max + PAST)).0;
    first(&text, max).to_owned()
}

/// The first `max` characters of `text`.
fn first(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

impl ApprovalNeed {
    /// Whether the message's people are the code owners of all changed files, as the policy
    /// names no one.
    pub(crate) fn wants_owners(&self) -> bool {
        self.folders.is_empty() && self.people.is_empty()
    }

    /// This need of the pull request `about` says, with its `facts`: the people whose approval
    /// counts are those the policy names, else the changed files' code owners, without the
    /// pusher that any of the three says.
    pub(crate) fn needed(&self, facts: &ApprovalFacts, about: ApprovalNeeded) -> ApprovalNeeded {
        let named = if self.wants_owners() {
            &facts.owners
        } else {
            &self.people
        };
        let counts = |person: &&ApprovalPerson| {
            let out = (self.not.iter())
                .chain(&facts.pusher)
                .chain(&about.pusher)
                .chain(&about.other_pushers);
            !person.bot()
                && !out
                    .into_iter()
                    .any(|n| n.eq_ignore_ascii_case(&person.name))
        };
        let once = |named: &mut dyn Iterator<Item = &ApprovalPerson>| {
            let mut people: Vec<ApprovalPerson> = Vec::new();
            for person in named {
                let known = |p: &ApprovalPerson| p.name.eq_ignore_ascii_case(&person.name);
                if people.len() < MAX_LISTED && !people.iter().any(known) {
                    people.push(person.clone());
                }
            }
            people
        };
        let people = once(&mut named.iter().filter(counts));
        let mut pushers: Vec<String> = Vec::new();
        let named_pushers = [&self.pusher, &facts.pusher, &about.pusher];
        for name in (named_pushers.into_iter().flatten()).chain(&about.other_pushers) {
            if !pushers.iter().any(|known| known.eq_ignore_ascii_case(name)) {
                pushers.push(name.clone());
            }
        }
        let own = |person: &&ApprovalPerson| {
            let mut whose = pushers.iter().chain(&self.author);
            !person.bot() && whose.any(|name| name.eq_ignore_ascii_case(&person.name))
        };
        let own = once(&mut named.iter().filter(own));
        let mut pushers = pushers.into_iter();
        let title = facts.title.as_ref().unwrap_or(&about.title).clone();
        let fixes = if facts.fixes.is_empty() {
            &about.fixes
        } else {
            &facts.fixes
        };
        ApprovalNeeded {
            title,
            approvals: self.approvals,
            folders: self.folders.clone(),
            not_last_pusher: self.not_last_pusher,
            pusher: pushers.next(),
            other_pushers: pushers.collect(),
            author: self.author.clone(),
            people,
            own,
            approved_by: self.approved_by.clone(),
            fixes: fixes.clone(),
            size: facts.size.clone(),
            ..about
        }
        .bounded()
    }
}

/// The approval `policy` still needs on `head`, which `pusher` pushed, by the pull request's
/// `reviews` and what `approvals` works out from them. None once it is approved or no one must
/// approve it, and while a reviewer asks for changes. When the policy names nothing that is
/// missing, or couldn't be read, GitHub's decision REVIEW_REQUIRED says that an approval is.
pub(crate) fn need(
    policy: &Policy,
    reviews: &PullReviews,
    approvals: &Approvals,
    head: &str,
    pusher: Option<&str>,
) -> Option<ApprovalNeed> {
    const CHANGES: &str = "CHANGES_REQUESTED";
    if approvals.ready
        || reviews.decision.as_deref() == Some(CHANGES)
        || reviews.reviews.iter().any(|review| review.state == CHANGES)
    {
        return None;
    }
    let approved = u32::try_from(approvals.approved.len()).unwrap_or(u32::MAX);
    let lacking = policy.required.saturating_sub(approved);
    let uncovered: Vec<_> = policy
        .owned
        .iter()
        .zip(&approvals.paths)
        .filter(|(_, path)| path.approved_by.is_none())
        .map(|(owned, _)| owned)
        .collect();
    let not_last_pusher =
        policy.last_push && approvals.last_push.as_ref().is_none_or(|p| !p.approved);
    // An approval of an earlier head that still counts adds nothing, unless the last push needs
    // an approval of its own.
    let approved_by: Vec<String> = (reviews.reviews.iter())
        .filter(|review| {
            review.state == "APPROVED"
                && (review.commit.as_deref() == Some(head)
                    || !not_last_pusher && approvals.approved.contains(&review.login))
        })
        .map(|review| review.login.clone())
        .collect();
    Some(ApprovalNeed {
        approvals: (lacking > 0).then_some(lacking),
        folders: uncovered.iter().map(|o| o.pattern.clone()).collect(),
        not_last_pusher,
        people: people_of(uncovered.iter().flat_map(|o| &o.owners)),
        not: (approved_by.iter().cloned())
            .chain(reviews.author.clone())
            .chain(pusher.map(str::to_owned))
            .collect(),
        approved_by,
        pusher: pusher.map(str::to_owned),
        author: reviews.author.clone(),
    })
}

fn people_of<'a>(owners: impl Iterator<Item = &'a Owner>) -> Vec<ApprovalPerson> {
    owners.map(|o| ApprovalPerson::of(&o.reviewer)).collect()
}

/// The facts read for a head, with the base branch whose code owners they have, if any: kept
/// until the head changes, or the code owners of another base branch are asked for.
#[derive(Default)]
pub(crate) struct ReadFacts(Option<(String, Option<String>, ApprovalFacts)>);

impl ReadFacts {
    /// See [`super::PullRequests::approval_facts`]; `head` is the pull request's.
    pub(crate) async fn read(
        &mut self,
        pulls: &dyn super::PullRequests,
        share: &str,
        number: u64,
        head: &str,
        owners_on: Option<&str>,
    ) -> Result<&ApprovalFacts> {
        let kept = self.0.take().filter(|(at, base, _)| {
            at == head && (owners_on.is_none() || base.as_deref() == owners_on)
        });
        let kept = match kept {
            Some(kept) => kept,
            None => {
                let facts = pulls.approval_facts(share, number, owners_on).await?;
                (head.to_owned(), owners_on.map(str::to_owned), facts)
            }
        };
        Ok(&self.0.insert(kept).2)
    }
}

/// Whether the base branch requires checks, once each it requires has passed on the head; none
/// while one hasn't, or while not all of the head's checks (`head`) are listed: one that never
/// started is missing from them, and GitHub counts the others as passed. When its rules
/// (`rules`) can't be read, all of the head's checks count, and without any the repository must
/// have no CI workflow (`workflows`).
fn checks_met(
    now: &Status,
    head: Option<&[HeadCheck]>,
    rules: Option<&MergeRules>,
    workflows: Option<bool>,
) -> Option<bool> {
    // Azure Repos: a blocking build that hasn't passed is an unmet policy, a wait of its own.
    if now.approval.is_some() {
        let ran = head.is_some_and(|checks| !checks.is_empty());
        return Some(ran || rules.is_some_and(|rules| !rules.rules.checks.is_empty()));
    }
    match rules.filter(|rules| readable(rules)) {
        Some(rules) if !requires_checks(rules) => Some(false),
        Some(rules) => {
            let unmet = rules.checks_unmet(Some(head?));
            (unmet.iter().all(|rule| own_check(&rule.text))).then_some(true)
        }
        None if now.ci_started => (!now.checks_pending_or_failed).then_some(true),
        None => (workflows == Some(false)).then_some(false),
    }
}

/// Whether all the rules that can require a check were read.
fn readable(rules: &MergeRules) -> bool {
    rules.rules.rules_error.is_none() && rules.rules.protection_error.is_none()
}

/// Whether `rules` require a check other than the step's own `proofkin` status.
fn requires_checks(rules: &MergeRules) -> bool {
    (rules.rules.checks.iter()).any(|check| check.name != super::STATUS_CONTEXT)
}

/// Whether an unmet required check (a status check on Azure Repos) is the step's own `proofkin`
/// status, which fails only for what the pull request waits for: the approval.
fn own_check(text: &str) -> bool {
    let own = super::STATUS_CONTEXT;
    text.starts_with(&format!("required check `{own}` "))
        || text.starts_with(&format!("status check `{own}/{own}` "))
}

/// What a pull request step's look found, apart from the approval.
pub(crate) struct Look<'a> {
    pub now: &'a Status,
    /// Every check of the head, read when `now` doesn't list them all (see
    /// [`Look::needs_every_check`]).
    pub every_check: Option<Vec<HeadCheck>>,
    /// What the step waits for, its approvals among it.
    pub waiting: &'a [(String, Waiting)],
    pub merge_wait: Option<&'a str>,
    pub approvals: Option<&'a Approvals>,
    pub rules: Option<&'a MergeRules>,
    /// Its review threads were read, and none is unresolved.
    pub comments_resolved: bool,
    /// CI didn't start on the head, or a check of it was cancelled.
    pub ci_stopped: bool,
}

impl Look<'_> {
    /// Whether everything but the approval and the checks is there: it is no draft, no review
    /// comment is open, and each thing the step waits for is the approval.
    pub(crate) fn waits_for_approval_alone(&self) -> bool {
        !self.now.is_draft
            && !self.ci_stopped
            && self.comments_resolved
            && self.other_waits().is_empty()
    }

    /// What it waits for beside the approval, the checks, its comments and being a draft.
    pub(crate) fn other_waits(&self) -> Vec<&str> {
        let missing = self.approvals.map(Approvals::missing).unwrap_or_default();
        let approval = |why: &String| {
            missing.contains(why)
                || own_check(why)
                || (self.now.policies_unmet.iter()).any(|p| p.approval && p.rule.text == *why)
        };
        let merge = self.merge_wait.filter(|why| *why != super::BLOCKED_WAIT);
        let waiting = self.waiting.iter().filter(|(why, _)| !approval(why));
        merge
            .into_iter()
            .chain(waiting.map(|(why, _)| why.as_str()))
            .collect()
    }

    /// The required checks that haven't passed, each in words, as far as the head's are listed;
    /// all of its checks count while the base branch's rules can't be read.
    pub(crate) fn unmet_checks(&self) -> Vec<String> {
        let Some(head) = self.head_checks() else {
            return Vec::new();
        };
        if let Some(rules) = self.rules.filter(|rules| readable(rules)) {
            let unmet = rules.checks_unmet(Some(head)).into_iter();
            return unmet
                .map(|rule| rule.text)
                .filter(|text| !own_check(text))
                .collect();
        }
        (head.iter())
            .filter(|check| check.name != super::STATUS_CONTEXT)
            .filter_map(|check| {
                let name = check.name.replace('`', "'");
                match check.state {
                    CheckState::Passed => None,
                    CheckState::Pending => Some(format!("check `{name}` is still running")),
                    CheckState::Failed => Some(format!("check `{name}` failed")),
                }
            })
            .collect()
    }

    /// Whether the base branch requires checks, and the head's aren't all listed.
    pub(crate) fn needs_every_check(&self) -> bool {
        self.now.approval.is_none()
            && self.head_checks().is_none()
            && (self.rules).is_some_and(|rules| readable(rules) && requires_checks(rules))
    }

    fn head_checks(&self) -> Option<&[HeadCheck]> {
        (self.now.head_checks.as_deref()).or(self.every_check.as_deref())
    }

    /// Whether only the repository's workflows can say that no check is required.
    pub(crate) fn needs_workflows(&self) -> bool {
        self.checks_met(None).is_none() && self.checks_met(Some(false)).is_some()
    }

    /// See [`checks_met`].
    pub(crate) fn checks_met(&self, workflows: Option<bool>) -> Option<bool> {
        checks_met(self.now, self.head_checks(), self.rules, workflows)
    }
}

/// The issues `closes` names (`#7`, `owner/repo#7`), as those of the pull request at `url`.
pub(crate) fn fixed(closes: &[String], url: &str) -> Vec<FixedIssue> {
    let url = url.to_ascii_lowercase();
    let own = |repo: &str| url.contains(&format!("/{}/", repo.to_ascii_lowercase()));
    closes
        .iter()
        .filter_map(|issue| {
            let (repo, number) = issue.trim().rsplit_once('#')?;
            Some(FixedIssue {
                repository: Some(repo)
                    .filter(|repo| repo.contains('/') && !own(repo))
                    .map(str::to_owned),
                number: number.parse().ok()?,
            })
        })
        .collect()
}

const DEPLOYMENTS_QUERY: &str = "query HeadDeployments($owner: String!, $name: String!, \
    $head: GitObjectID!) {
    repository(owner: $owner, name: $name) { object(oid: $head) { ... on Commit {
        deployments(first: 100) { nodes { environment
            statuses(first: 50) { nodes { state createdAt } }
        } }
    } } }
}";

/// Which of `environments`, that the base branch requires a deployment to, `slug`'s commit
/// `head` wasn't deployed to successfully, in words; none when it was to each. GitHub says of a
/// blocked merge neither that nor whether only the approval blocks it.
pub(crate) async fn deployment_missing(
    hub: &dyn Hub,
    slug: &str,
    head: &str,
    environments: &[String],
) -> Result<Option<String>> {
    if environments.is_empty() {
        return Ok(None);
    }
    let (owner, name) = slug
        .split_once('/')
        .context("expected a GitHub owner/repo")?;
    let variables = json!({ "owner": owner, "name": name, "head": head });
    let reply = hub.graphql(DEPLOYMENTS_QUERY, variables).await?;
    let listed = &reply.data["repository"]["object"]["deployments"]["nodes"];
    let (Some(deployments), true) = (listed.as_array(), reply.errors.is_empty()) else {
        let otherwise = "GitHub didn't list the deployments of the pull request's head";
        bail!("{}", super::approvals::first_error(&reply, otherwise));
    };
    let missing: Vec<String> = environments
        .iter()
        .filter(|environment| {
            !deployments.iter().any(|deployment| {
                let to = deployment["environment"].as_str();
                to.map(super::merge_rules::plain).as_ref() == Some(*environment)
                    && deployed(deployment)
            })
        })
        .map(|environment| format!("`{}`", environment.replace('`', "'")))
        .collect();
    Ok((!missing.is_empty()).then(|| {
        format!(
            "it still needs a successful deployment to {}",
            missing.join(", ")
        )
    }))
}

/// Whether `deployment` succeeded. GitHub makes one inactive once another commit is deployed to
/// its environment, which doesn't undo its success. Of statuses from the same second, the one
/// GitHub lists first is the newest.
fn deployed(deployment: &Value) -> bool {
    let statuses = deployment["statuses"]["nodes"].as_array();
    statuses
        .into_iter()
        .flatten()
        .filter(|status| status["state"] != "INACTIVE")
        .rev()
        .max_by_key(|status| status["createdAt"].as_str())
        .is_some_and(|status| status["state"] == "SUCCESS")
}

const FACTS_QUERY: &str = "query PullRequestFacts($owner: String!, $name: String!, \
    $number: Int!) {
    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
        title additions deletions changedFiles
        closingIssuesReferences(first: 20) { nodes { number repository { nameWithOwner } } }
        files(first: 100) { nodes { path additions deletions } pageInfo { hasNextPage } }
    } }
}";

/// What GitHub says of pull request `number` of `slug` for a message about its approval, and,
/// with a base branch in `owners_on`, the code owners that branch gives its changed files.
pub(crate) async fn read_facts(
    hub: &dyn Hub,
    slug: &str,
    number: u64,
    owners_on: Option<&str>,
) -> Result<ApprovalFacts> {
    let (owner, name) = slug
        .split_once('/')
        .context("expected a GitHub owner/repo")?;
    let variables = json!({ "owner": owner, "name": name, "number": number });
    let reply = hub.graphql(FACTS_QUERY, variables).await?;
    let pr = &reply.data["repository"]["pullRequest"];
    let Some(title) = pr["title"].as_str() else {
        let otherwise = format!("GitHub has no pull request #{number}");
        bail!("{}", super::approvals::first_error(&reply, &otherwise));
    };
    let owners = match owners_on {
        Some(base) => {
            let owned = super::approvals::owned_paths(hub, owner, name, number, base).await?;
            people_of(owned.iter().flat_map(|o| &o.owners))
        }
        None => Vec::new(),
    };
    let nodes = |list: &Value| list["nodes"].as_array().cloned().unwrap_or_default();
    let fixes = nodes(&pr["closingIssuesReferences"])
        .iter()
        .filter_map(|issue| {
            Some(FixedIssue {
                repository: issue["repository"]["nameWithOwner"]
                    .as_str()
                    .filter(|repo| !repo.eq_ignore_ascii_case(slug))
                    .map(str::to_owned),
                number: issue["number"].as_u64()?,
            })
        })
        .collect();
    let count = |value: &Value| value.as_u64().and_then(|n| usize::try_from(n).ok());
    let files: Vec<(String, u64)> = nodes(&pr["files"])
        .iter()
        .filter_map(|file| {
            let lines = |key: &str| file[key].as_u64().unwrap_or_default();
            let path = file["path"].as_str()?.to_owned();
            Some((path, lines("additions") + lines("deletions")))
        })
        .collect();
    let all = pr["files"]["pageInfo"]["hasNextPage"].as_bool() == Some(false);
    let size = count(&pr["changedFiles"])
        .zip(count(&pr["additions"]))
        .zip(count(&pr["deletions"]))
        .map(|((changed, added), removed)| ChangeSize {
            files: changed,
            added,
            removed,
            mostly: mostly(&files).filter(|_| all),
        });
    Ok(ApprovalFacts {
        title: Some(title.to_owned()),
        fixes,
        size,
        owners,
        pusher: None,
    })
}

/// The deepest folder with more than half of the changed lines of `files`.
fn mostly(files: &[(String, u64)]) -> Option<String> {
    let total: u64 = files.iter().map(|(_, lines)| lines).sum();
    let mut folder = String::new();
    loop {
        let next = files.iter().find_map(|(path, _)| {
            let (part, _) = path.strip_prefix(&folder)?.split_once('/')?;
            let inner = format!("{folder}{part}/");
            let inside = files.iter().filter(|(path, _)| path.starts_with(&inner));
            let lines: u64 = inside.map(|(_, lines)| lines).sum();
            (lines * 2 > total).then_some(inner)
        });
        match next {
            Some(inner) => folder = inner,
            None => return Some(folder).filter(|folder| !folder.is_empty()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Progress;
    use crate::repo_fit::{CheckSource, RequiredCheck};

    /// #4783: only the approval may be missing. A draft, an open review comment, CI that
    /// stopped, another wait, or a required check that hasn't passed each says nothing; the
    /// step's own `proofkin` status, which waits for the approval too, doesn't count.
    #[test]
    fn nothing_but_the_approval_may_be_missing() {
        let approvals = Approvals {
            required: 1,
            ..Approvals::default()
        };
        let wait = |why: &str| (why.to_owned(), Waiting::Person);
        let approval = [wait("1 of 1 approving reviews still needed")];
        let conflict = [approval[0].clone(), wait("a merge conflict")];
        let mut rules = MergeRules::default();
        let required = |name: &str| RequiredCheck {
            name: name.into(),
            source: CheckSource::AnySource,
        };
        rules.rules.checks = vec![required("ci"), required("proofkin")];
        let status = |ci: CheckState| Status {
            ci_started: true,
            checks_pending_or_failed: ci != CheckState::Passed,
            head_checks: Some(vec![
                HeadCheck {
                    name: "ci".into(),
                    state: ci,
                },
                HeadCheck {
                    name: "proofkin".into(),
                    state: CheckState::Failed,
                },
            ]),
            ..Status::default()
        };
        let passed = status(CheckState::Passed);
        let unmet = [CheckState::Pending, CheckState::Failed].map(status);
        let look = |now, waiting| Look {
            now,
            every_check: None,
            waiting,
            merge_wait: Some(crate::pulls::BLOCKED_WAIT),
            approvals: Some(&approvals),
            rules: Some(&rules),
            comments_resolved: true,
            ci_stopped: false,
        };
        let alone = look(&passed, &approval);
        assert!(alone.waits_for_approval_alone());
        assert_eq!(alone.checks_met(None), Some(true));

        let draft = Status {
            is_draft: true,
            ..Status::default()
        };
        let more = [
            look(&draft, &approval),
            look(&passed, &conflict),
            Look {
                comments_resolved: false,
                ..look(&passed, &approval)
            },
            Look {
                ci_stopped: true,
                ..look(&passed, &approval)
            },
            Look {
                merge_wait: Some("a merge conflict"),
                ..look(&passed, &approval)
            },
        ];
        for (at, look) in more.iter().enumerate() {
            assert!(!look.waits_for_approval_alone(), "case {at}");
        }
        for now in &unmet {
            assert_eq!(look(now, &approval).checks_met(None), None);
        }
    }

    /// #4783: GitHub counts a head's checks as passed while a required one never started. When
    /// it lists only some of them, that one counts as passed only once all are read.
    #[test]
    fn a_required_check_counts_as_passed_only_once_every_check_is_listed() {
        let now = Status {
            ci_started: true,
            ..Status::default()
        };
        let mut rules = MergeRules::default();
        rules.rules.checks = vec![RequiredCheck {
            name: "e2e".into(),
            source: CheckSource::AnySource,
        }];
        let met = |names: Option<&[&str]>| {
            let passed = |name: &&str| HeadCheck {
                name: (*name).to_owned(),
                state: CheckState::Passed,
            };
            let look = Look {
                now: &now,
                every_check: names.map(|names| names.iter().map(passed).collect()),
                waiting: &[],
                merge_wait: None,
                approvals: None,
                rules: Some(&rules),
                comments_resolved: true,
                ci_stopped: false,
            };
            (look.needs_every_check(), look.checks_met(None))
        };
        assert_eq!(met(None), (true, None));
        assert_eq!(met(Some(&["lint"])), (false, None));
        assert_eq!(met(Some(&["lint", "e2e"])), (false, Some(true)));
    }

    /// #4783: a required deployment counts by its newest status, the first listed of those from
    /// the same second, and a success that another commit's deployment made inactive still
    /// does. What GitHub didn't list is an error, never a success.
    #[tokio::test]
    async fn a_required_deployment_is_missing_until_its_newest_one_succeeded() {
        use crate::tracker::Reply;

        struct Deployments(Value);
        #[async_trait::async_trait]
        impl Hub for Deployments {
            async fn get(&self, _: &str) -> Result<Value> {
                bail!("nothing else is read")
            }
            async fn graphql(&self, query: &str, _: Value) -> Result<Reply> {
                assert!(query.starts_with("query HeadDeployments("), "{query}");
                Ok(Reply {
                    data: self.0.clone(),
                    errors: Vec::new(),
                    retry_after: None,
                })
            }
            async fn post(&self, _: &str, _: Value) -> Result<()> {
                bail!("nothing is posted")
            }
        }
        let missing = async |data: Value| {
            let environments = ["prod".to_owned()];
            deployment_missing(&Deployments(data), "acme/app", "abc", &environments).await
        };
        for (to, states, met) in [
            ("prod", vec!["PENDING", "SUCCESS"], true),
            ("prod", vec!["SUCCESS", "INACTIVE"], true),
            ("staging", vec!["SUCCESS"], false),
            ("prod", vec!["SUCCESS", "FAILURE"], false),
            ("prod", vec!["WAITING", "INACTIVE"], false),
            ("prod", vec![], false),
        ] {
            // GitHub lists the newest first.
            let statuses: Vec<Value> = (states.iter().enumerate().rev())
                .map(|(at, state)| {
                    json!({ "state": state, "createdAt": format!("2026-07-01T10:0{at}:00Z") })
                })
                .collect();
            let deployment = json!({ "environment": to, "statuses": { "nodes": statuses } });
            let data = json!({ "repository": { "object": {
                "deployments": { "nodes": [deployment] } } } });
            let said = missing(data).await.unwrap();
            let needs = "it still needs a successful deployment to `prod`";
            assert_eq!(said.as_deref(), (!met).then_some(needs), "{to}: {states:?}");
        }
        for (newest_first, met) in [
            (["FAILURE", "SUCCESS"], false),
            (["SUCCESS", "PENDING"], true),
        ] {
            let statuses = newest_first
                .map(|state| json!({ "state": state, "createdAt": "2026-07-01T10:00:00Z" }));
            let deployment = json!({ "environment": "prod", "statuses": { "nodes": statuses } });
            let data = json!({ "repository": { "object": {
                "deployments": { "nodes": [deployment] } } } });
            let said = missing(data).await.unwrap();
            assert_eq!(said.is_none(), met, "{newest_first:?}");
        }
        let unlisted = json!({ "repository": { "object": null } });
        assert!(missing(unlisted).await.is_err());
    }

    /// #4783: a branch that requires no check has none missing, and when its rules can't be
    /// read, CI must have passed, or the repository have no CI at all.
    #[test]
    fn without_readable_rules_ci_must_have_passed_or_not_exist() {
        let met = |now: &Status, rules: Option<&MergeRules>, workflows| {
            checks_met(now, None, rules, workflows)
        };
        let quiet = Status::default();
        let passed = Status {
            ci_started: true,
            ..Status::default()
        };
        let failed = Status {
            ci_started: true,
            checks_pending_or_failed: true,
            ..Status::default()
        };
        assert_eq!(met(&quiet, Some(&MergeRules::default()), None), Some(false));
        let mut unreadable = MergeRules::default();
        unreadable.rules.rules_error = Some("HTTP 403".into());
        for rules in [None, Some(&unreadable)] {
            assert_eq!(met(&passed, rules, None), Some(true));
            assert_eq!(met(&failed, rules, Some(false)), None);
            assert_eq!(met(&quiet, rules, Some(true)), None);
            assert_eq!(met(&quiet, rules, None), None);
            assert_eq!(met(&quiet, rules, Some(false)), Some(false));
        }
    }

    /// #4783: the issues a plan's step closes are the pull request's own repository's unless
    /// they name another, on GitHub and on Azure Repos.
    #[test]
    fn issues_a_step_closes_name_their_repository_only_when_it_is_another() {
        let closes = ["#7", "acme/app#8", "acme/web#9", "nothing"].map(str::to_owned);
        let named: Vec<_> = fixed(&closes, "https://github.com/Acme/app/pull/1")
            .into_iter()
            .map(|issue| (issue.repository, issue.number))
            .collect();
        assert_eq!(named, [(None, 7), (None, 8), (Some("acme/web".into()), 9)]);
    }

    /// #4783: the boss keeps no more of a worker's report than a step's look says, however much
    /// was sent, and a secret at a cut goes whole.
    #[test]
    fn a_workers_report_is_cut_to_what_a_look_says() {
        let long = "é".repeat(20_000);
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let person = ApprovalPerson {
            name: long.clone(),
            shown: Some(long.clone()),
            team: true,
        };
        let issue = FixedIssue {
            repository: Some(long.clone()),
            number: 7,
        };
        let sent = ApprovalNeeded {
            number: 7,
            title: format!("{} {token}", "x".repeat(MAX_TITLE_CHARS - 10)),
            description: long.clone(),
            folders: vec![long.clone(); 60],
            pusher: Some(long.clone()),
            other_pushers: vec![long.clone(); 60],
            approved_by: vec![long.clone(); 60],
            people: vec![person; 60],
            fixes: vec![issue; 60],
            size: Some(ChangeSize {
                files: 3,
                mostly: Some(long),
                ..ChangeSize::default()
            }),
            ..ApprovalNeeded::default()
        };
        let kept = sent.bounded();
        assert!(!kept.title.contains("ghp_"), "{}", kept.title);
        let chars = |text: &str| text.chars().count();
        assert_eq!(chars(&kept.title), MAX_TITLE_CHARS);
        assert_eq!(chars(&kept.description), MAX_DESCRIPTION_CHARS);
        let listed = [
            kept.folders.len(),
            kept.people.len(),
            kept.fixes.len(),
            kept.other_pushers.len(),
            kept.approved_by.len(),
        ];
        assert_eq!(listed, [MAX_LISTED; 5]);
        let size = kept.size.unwrap();
        let person = &kept.people[0];
        for name in [
            &kept.folders[0],
            kept.pusher.as_ref().unwrap(),
            &kept.other_pushers[0],
            &kept.approved_by[0],
            &person.name,
            person.shown.as_ref().unwrap(),
            kept.fixes[0].repository.as_ref().unwrap(),
            size.mostly.as_ref().unwrap(),
        ] {
            assert_eq!(chars(name), MAX_NAME_CHARS);
        }
        assert_eq!((kept.number, size.files, person.team), (7, 3, true));
    }

    /// #4783: the boss tells a worker that doesn't report this from one that found nothing
    /// to ask for, and reads a newer worker's report that says more.
    #[test]
    fn a_worker_that_doesnt_report_the_approval_is_told_apart() {
        let read = |mut said: Value| {
            let whole = serde_json::to_value(Progress::default()).unwrap();
            for (key, value) in whole.as_object().unwrap() {
                let said = said.as_object_mut().unwrap();
                said.entry(key.clone()).or_insert_with(|| value.clone());
            }
            serde_json::from_value::<Progress>(said).unwrap()
        };
        let pull = json!({ "number": 7, "url": "https://github.com/acme/app/pull/7" });
        assert!(read(json!({ "pull": pull })).approval_unreported());
        assert!(
            !read(json!({})).approval_unreported(),
            "no pull request yet"
        );
        let nothing = read(json!({ "pull": pull, "approval": {} }));
        assert!(!nothing.approval_unreported());
        assert_eq!(
            nothing.approval.as_deref(),
            Some(&ApprovalReport::default())
        );
        let needed = json!({ "number": 7, "people": [{ "name": "alice", "new": 1 }], "new": 1 });
        let newer = read(json!({ "pull": pull, "approval": { "needed": needed, "new": 1 } }));
        let needed = newer.approval.unwrap().needed.unwrap();
        assert_eq!(
            (needed.number, needed.people[0].name.as_str()),
            (7, "alice")
        );
    }
}
