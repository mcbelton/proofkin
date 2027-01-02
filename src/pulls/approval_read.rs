//! The boss's own look at a pull request that waits only for someone else's approval (#4783), as
//! a step reported it or as the owner asks for it: what a worker reports is untrusted, and
//! minutes pass before a message asks for the approval. It decides as the step does
//! ([`super::approval_need`]), from what the boss's account for the pull request's host reads,
//! and changes nothing there. A worker's word stands only where the boss has no such account:
//! one it has but can't use now is an error.

use anyhow::{Context, Result, bail};

use super::approval_need::{self, ApprovalNeeded, Look};
use super::merge_rules::{self, MergeRules};
use super::{Status, approvals, reviews};
use crate::azure_repos::AzureRepos;
use crate::github::GithubCredentials;
use crate::plan::boss_hub::{BossAccount, boss_account};
use crate::profile::Profile;
use crate::protocol::Waiting;
use crate::repo_account::{RepoAccounts, RepoHost, RepoRef};
use crate::repo_settings::same_repo;
use crate::tracker::GhApi;
use crate::workiq::notice::clean_to;

/// The pull request a step reported, or the owner asks for, as the boss looks for it.
pub(crate) struct Told<'a> {
    pub number: u64,
    pub url: &'a str,
    /// The commit that needs the approval, or none for the one it is at now.
    pub head: Option<&'a str>,
    /// The branch the step opens it from, when the boss knows it.
    pub branch: Option<&'a str>,
    /// Who pushed the head by its step's report, which knows it also when GitHub links the
    /// commit's e-mail to no account. A worker's word: it only leaves that person out.
    pub pusher: Option<&'a str>,
    /// Who else its step's report says may have pushed it, taken the same way.
    pub other_pushers: &'a [String],
    /// Whether the boss merges it, as the boss's owner set.
    pub boss_merges: bool,
}

/// What the boss found of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seen {
    /// The boss has no account that reads the repository, and why.
    NoAccount(String),
    /// Only this approval is missing at its head.
    Needed(Box<ApprovalNeeded>),
    /// Its head changed: what its step reports next counts.
    NotNow,
    /// It isn't the step's, something else is missing too, or no one has to approve it: which.
    More(String),
    Approved,
    Merged,
    Closed,
}

/// How the pull request stands, or what is known without its approvals.
enum At {
    Open(Box<Status>),
    Known(Seen),
}

/// How the pull request `told` stands by its `status`. An open one from another branch isn't the
/// step's, whatever its worker says.
fn standing(status: Status, told: &Told) -> At {
    match status.state.as_str() {
        "OPEN" => {}
        "MERGED" => return At::Known(Seen::Merged),
        _ => return At::Known(Seen::Closed),
    }
    let from = status.head.as_ref().map(|at| at.branch.as_str());
    if let Some(branch) = told.branch.filter(|branch| from != Some(*branch)) {
        return At::Known(Seen::More(format!(
            "pull request #{} isn't the one its step opened from the branch {branch}",
            told.number
        )));
    }
    let at = |head: &str| (status.head.as_ref()).is_some_and(|at| at.commit == head);
    if told.head.is_none_or(at) {
        At::Open(Box::new(status))
    } else {
        At::Known(Seen::NotNow)
    }
}

/// The most characters of each thing a pull request waits for, which its host names.
const WAIT_CHARS: usize = 120;
/// The most of them named.
const MAX_WAITS: usize = 5;

/// What the host names of `waits`, each on one line and cut.
fn named<S: AsRef<str>>(waits: &[S]) -> String {
    let shown = waits.iter().take(MAX_WAITS);
    let mut named: Vec<String> = shown
        .map(|why| clean_to(why.as_ref(), WAIT_CHARS))
        .collect();
    if waits.len() > MAX_WAITS {
        named.push(format!("and {} more", waits.len() - MAX_WAITS));
    }
    named.join("; ")
}

/// All else than the approval that `look` finds missing, when anything is.
fn more(look: &Look) -> Option<Seen> {
    if look.waits_for_approval_alone() {
        return None;
    }
    let mut why: Vec<String> = Vec::new();
    if look.now.is_draft {
        why.push(DRAFT.to_owned());
    }
    if !look.comments_resolved {
        why.push("a review comment on it is open".to_owned());
    }
    let unmet = look.unmet_checks();
    if !unmet.is_empty() {
        why.push(not_passed(&unmet));
    }
    let waits = look.other_waits();
    if !waits.is_empty() && !look.now.is_draft {
        let waits = named(&waits);
        why.push(format!(
            "something else keeps it from merging too ({waits})"
        ));
    } else if why.is_empty() {
        why.push("a check of it was cancelled or didn't start".to_owned());
    }
    Some(Seen::More(why.join(", and ")))
}

/// That the checks `unmet` haven't passed, naming those that are known.
fn not_passed(unmet: &[String]) -> String {
    if unmet.is_empty() {
        return NOT_PASSED.to_owned();
    }
    format!("{NOT_PASSED} ({})", named(unmet))
}

const DRAFT: &str = "it is a draft";
const NOT_PASSED: &str = "not all its required checks passed";
const NO_ONE: &str = "no one has to approve it now, or a reviewer asks for changes";

/// Reads with `profile`'s account how the pull request `told` of `repo` stands, and what a
/// message says of it when only an approval is missing.
pub(crate) async fn look(profile: &Profile, repo: &RepoRef, told: Told<'_>) -> Result<Seen> {
    if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos {
        let Some(kept) = kept_azure(profile, repo)? else {
            return Ok(Seen::NoAccount(format!(
                "the boss has no account for {repo}"
            )));
        };
        let azure = AzureRepos::for_boss(profile, &kept.host, &kept.slug).await?;
        return on_azure(&azure, told).await;
    }
    match boss_account(profile, &repo.host, &repo.slug).await? {
        BossAccount::Ready(creds) => on_github(&creds, &repo.slug, told).await,
        BossAccount::Missing(why) => Ok(Seen::NoAccount(why)),
        BossAccount::Unusable(why) => bail!(why),
    }
}

/// `repo`, on Azure Repos, as the boss has an account for it, if it has one. Compared as the
/// owner's settings are, without case: a link its worker writes in another case mustn't look like
/// a repository the boss has no account for, or the worker's word alone would count.
fn kept_azure(profile: &Profile, repo: &RepoRef) -> Result<Option<RepoRef>> {
    let kept = RepoAccounts::load(&profile.account_profile()?.dir)?;
    let mut repos = kept.accounts.into_iter().map(|connected| connected.repo);
    Ok(repos.find(|kept| same_repo(kept, repo)))
}

/// What a message says of the pull request `told` beside what its host has, as `now` it stands
/// at `head`.
fn about(told: &Told, head: &str, now: &Status, checks_required: bool) -> ApprovalNeeded {
    let described = now.description.as_ref().map(|d| d.text.clone());
    ApprovalNeeded {
        number: told.number,
        url: told.url.to_owned(),
        head: head.to_owned(),
        description: described.unwrap_or_default(),
        pusher: told.pusher.map(str::to_owned),
        other_pushers: told.other_pushers.to_vec(),
        boss_merges: told.boss_merges,
        checks_required,
        ..ApprovalNeeded::default()
    }
}

async fn on_github(creds: &GithubCredentials, slug: &str, told: Told<'_>) -> Result<Seen> {
    let number = told.number;
    let reply = creds.pull_request_state(slug, number).await?;
    let pr = &reply.data["repository"]["pullRequest"];
    let Some(state) = pr["state"].as_str() else {
        let of_repository = |path: &[serde_json::Value]| path.len() == 1 && path[0] == "repository";
        let unseen = reply
            .errors
            .iter()
            .find(|e| e.kind.as_deref() == Some("NOT_FOUND") && of_repository(&e.path));
        if let Some(error) = unseen {
            return Ok(Seen::NoAccount(error.message.clone()));
        }
        let otherwise = format!("GitHub has no pull request #{number}");
        bail!("{}", approvals::first_error(&reply, &otherwise));
    };
    let mut pr = pr.clone();
    if state == "OPEN" {
        creds.read_whole_rollup(slug, number, &mut pr).await?;
    }
    let pr = &pr;
    let head = (told.head.or(pr["headRefOid"].as_str()))
        .context("GitHub didn't report the pull request's head commit")?;
    let checks = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"];
    let runs = checks["contexts"]["nodes"].as_array();
    let jobs = match runs.filter(|runs| runs.iter().any(crate::github::jobs::cancelled_run)) {
        Some(runs) if state == "OPEN" => Some(
            creds
                .head_jobs(&creds.host, slug, head, runs, &mut None)
                .await?,
        ),
        _ => None,
    };
    let now = super::github_status(pr, state, jobs.as_ref(), reply.errors.is_empty());
    let now = match standing(now, &told) {
        At::Open(now) => now,
        At::Known(seen) => return Ok(seen),
    };
    let base = now
        .base
        .clone()
        .context("GitHub didn't report the base branch")?;
    // One from a fork has no head of its own in the status.
    let id = pr["id"].as_str().unwrap_or_default();
    let hub = GhApi::new(creds.clone());
    let rules = merge_rules::read_branch(&hub, slug, &base).await;
    let policy = approvals::policy_of(&hub, slug, number, &base, rules.clone()).await?;
    let given = approvals::read_reviews(&hub, slug, number).await?;
    let pusher = given.head_committer.as_deref();
    let approvals = approvals::work_out(&policy, &given, head, pusher, &Default::default());
    if approvals.given() {
        return Ok(Seen::Approved);
    }
    let Some(need) = approval_need::need(&policy, &given, &approvals, head, pusher) else {
        return Ok(Seen::More(NO_ONE.to_owned()));
    };
    let threads = reviews::read_threads(slug, creds, id, false, true).await?;
    let rules = MergeRules {
        branch: base.clone(),
        rules,
        ..MergeRules::default()
    };
    let missing = approvals.missing();
    let mut waiting: Vec<(String, Waiting)> = Vec::new();
    let mut merge_wait = now.merge_wait();
    // GitHub says only that the merge is blocked: the approvals say by what, else the base
    // branch's other rules, as the step names them.
    if merge_wait.as_deref() == Some(super::BLOCKED_WAIT) {
        if missing.is_empty() {
            let others = rules.others().into_iter();
            waiting.extend(others.map(|rule| (rule.text, Waiting::Person)));
        } else {
            merge_wait = None;
        }
    }
    let look = Look {
        now: &now,
        every_check: None,
        waiting: &waiting,
        merge_wait: merge_wait.as_deref(),
        approvals: Some(&approvals),
        rules: Some(&rules),
        comments_resolved: threads.unresolved == 0 && threads.open.is_empty(),
        ci_stopped: now.checks_cancelled.is_some(),
    };
    if let Some(more) = more(&look) {
        return Ok(more);
    }
    let environments = &rules.rules.deployments;
    if let Some(missing) = approval_need::deployment_missing(&hub, slug, head, environments).await?
    {
        return Ok(Seen::More(missing));
    }
    let workflows = match look.needs_workflows() {
        true => Some(!creds.workflow_files(slug).await?.is_empty()),
        false => None,
    };
    let Some(checks_required) = look.checks_met(workflows) else {
        return Ok(Seen::More(not_passed(&look.unmet_checks())));
    };
    let owners_on = need.wants_owners().then_some(base.as_str());
    let facts = approval_need::read_facts(&hub, slug, number, owners_on).await?;
    let about = about(&told, head, &now, checks_required);
    Ok(Seen::Needed(Box::new(need.needed(&facts, about))))
}

/// See [`look`].
pub(crate) async fn on_azure(azure: &AzureRepos, told: Told<'_>) -> Result<Seen> {
    let number = told.number;
    let now = match standing(azure.status(number).await?, &told) {
        At::Open(now) => now,
        At::Known(seen) => return Ok(seen),
    };
    let Some(need) = now.approval.as_deref() else {
        // Its blocking policies hold nothing back, its approvals among them, or only others do.
        return Ok(match now.merge_state.as_deref() {
            Some("CLEAN") => Seen::Approved,
            _ if now.approved => Seen::Approved,
            // Which approval either still needs isn't read.
            _ if now.is_draft => Seen::More(DRAFT.to_owned()),
            Some("DIRTY") => Seen::More("it has merge conflicts".to_owned()),
            _ => Seen::More(NO_ONE.to_owned()),
        });
    };
    let threads = azure.review_threads(number, false).await?;
    let mut merge_wait = now.merge_wait();
    let mut waiting: Vec<(String, Waiting)> = Vec::new();
    let policies = [super::POLICIES_PENDING_WAIT, super::POLICY_REJECTED_WAIT];
    if !now.policies_unmet.is_empty()
        && merge_wait.as_deref().is_some_and(|w| policies.contains(&w))
    {
        let unmet = now.policies_unmet.iter();
        waiting.extend(unmet.map(|unmet| (unmet.rule.text.clone(), Waiting::Person)));
        merge_wait = None;
    }
    let look = Look {
        now: &now,
        every_check: None,
        waiting: &waiting,
        merge_wait: merge_wait.as_deref(),
        approvals: None,
        rules: None,
        comments_resolved: threads.unresolved == 0 && threads.open.is_empty(),
        ci_stopped: now.checks_cancelled.is_some(),
    };
    if let Some(more) = more(&look) {
        return Ok(more);
    }
    let Some(checks_required) = look.checks_met(None) else {
        return Ok(Seen::More(not_passed(&look.unmet_checks())));
    };
    let facts = azure.approval_facts(number).await?;
    // The commit this status was read with, never one pushed since.
    let head = (told.head.or(now.source_commit.as_deref()))
        .context("Azure DevOps didn't report the pull request's head commit")?;
    let about = about(&told, head, &now, checks_required);
    Ok(Seen::Needed(Box::new(need.needed(&facts, about))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo_account::{AZURE_HOST, Connected, RepoAccount};

    /// #4783: a worker that writes an Azure Repos repository in another case than the boss's
    /// account was connected with doesn't make the boss go by the worker's word.
    #[test]
    fn a_link_in_another_case_doesnt_hide_the_boss_account_of_an_azure_repository() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let repo = |slug: &str| RepoRef {
            host: AZURE_HOST.into(),
            slug: slug.into(),
        };
        let accounts = RepoAccounts {
            accounts: vec![Connected {
                repo: repo("contoso/Shop/web"),
                account: RepoAccount::AzureToken,
            }],
        };
        let saved = serde_json::to_vec(&accounts).unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        std::fs::write(RepoAccounts::path(&profile.dir), saved).unwrap();
        for link in ["contoso/Shop/web", "Contoso/shop/WEB"] {
            let kept = kept_azure(&profile, &repo(link)).unwrap();
            assert_eq!(kept, Some(repo("contoso/Shop/web")), "{link}");
        }
        assert_eq!(
            kept_azure(&profile, &repo("contoso/Shop/api")).unwrap(),
            None
        );
    }
}
