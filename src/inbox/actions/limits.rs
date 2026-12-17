//! The limits Proofkin keeps on the built-in handlers of questions and build failures (#2190,
//! #2618): a repository question (see [`super::repo_question`]), a status question (see
//! [`super::status_question`]) and a build failure on a pull request the owner opened by hand
//! (see [`super::build_failure`]). Proofkin checks them itself, on the server, whatever the
//! owner configured and whatever a model proposed:
//!
//! - a handler made from one of them takes only the actions it allows (see [`check_actions`]):
//!   replies for the questions, a plan for a build failure;
//! - each of its proposals acts only in a repository connected and on for the Inbox, and a plan
//!   always names one (see [`refuses`]);
//! - a plan never asks for an operation Proofkin's steps must not do (see [`forbidden`]):
//!   approving or merging past the branch's rules, deploying, changing secrets, permissions or
//!   collaborators, deleting, force pushing;
//! - it acts on its own only while the owner is away, even when they set it to act always (see
//!   [`super::policies`]).
//!
//! A refused proposal isn't made, on its own or on a sign-off, and its run says why.

use std::sync::LazyLock;

use regex::Regex;

use super::handlers::ActionKind;
use crate::inbox::{InboxRepos, Item, Source, Triage};
use crate::profile::Profile;
use crate::repo_account::RepoAccounts;

/// Fails, saying why, unless each of `actions`, those a handler made from the built-in `name`
/// takes, is one of the `allowed`.
pub fn check_actions<'a>(
    name: &str,
    allowed: &[ActionKind],
    actions: impl IntoIterator<Item = &'a ActionKind>,
) -> Result<(), String> {
    let refused: Vec<String> = actions
        .into_iter()
        .filter(|action| !allowed.contains(action))
        .map(ToString::to_string)
        .collect();
    if refused.is_empty() {
        return Ok(());
    }
    let allowed: Vec<String> = allowed.iter().map(ToString::to_string).collect();
    Err(format!(
        "the built-in handler '{name}' takes only {}, not {}",
        allowed.join(" and "),
        refused.join(" or ")
    ))
}

/// Why Proofkin refuses to make a change of `action`, in `repo`, whose text is `text`, for a
/// handler made from a built-in that takes only the `allowed` actions, if it does: an action it
/// doesn't take, a repository that isn't connected and on for `profile`'s Inbox (or none), or a
/// plan that asks for an operation Proofkin's steps must not do (see [`forbidden`]).
pub fn refuses(
    allowed: &[ActionKind],
    profile: &Profile,
    action: ActionKind,
    repo: Option<&str>,
    text: &str,
) -> Option<String> {
    if !allowed.contains(&action) {
        return Some(format!("this handler doesn't take the action {action}"));
    }
    let Some(repo) = repo else {
        return Some(format!(
            "its {action} names no repository: this handler acts only in a repository on for \
             the Inbox"
        ));
    };
    if !on_for_inbox(profile, repo) {
        return Some(format!(
            "{repo} isn't a connected repository on for the Inbox: this handler acts only in one"
        ));
    }
    if action == ActionKind::Plan
        && let Some(what) = forbidden(text)
    {
        return Some(format!(
            "the plan asks to {what}, which Proofkin never does for this handler: make that \
             change yourself"
        ));
    }
    None
}

/// Whether `repo` (`host/slug`, in any case) is a repository connected and on for `profile`'s
/// Inbox. Not when their settings can't be read.
pub fn on_for_inbox(profile: &Profile, repo: &str) -> bool {
    let (Ok(repos), Ok(accounts)) = (InboxRepos::load(profile), RepoAccounts::load(&profile.dir))
    else {
        return false;
    };
    repos
        .on(&accounts)
        .iter()
        .any(|(settings, _)| settings.repo.to_string().eq_ignore_ascii_case(repo.trim()))
}

/// The repository `triage` named, when it is one of `repos` (`host/slug`, in any case, the
/// repositories catalog); or why not.
pub fn triaged_repo<'a>(triage: &'a Triage, repos: &[String]) -> Result<&'a str, String> {
    let repo = triage
        .repo
        .as_deref()
        .ok_or("it names none of your repositories on for the Inbox")?;
    if !in_repos(repo, repos) {
        return Err(format!(
            "{repo} isn't one of your repositories on for the Inbox"
        ));
    }
    Ok(repo)
}

/// Fails, saying why, unless each pull request, issue and repository `items` name is in one
/// of `repos` (`host/slug`, in any case).
pub fn named_in(items: &[&Item], repos: &[String]) -> Result<(), String> {
    let outside = items
        .iter()
        .flat_map(|item| &item.refs)
        .find(|named| named.repo().is_some_and(|repo| !in_repos(repo, repos)));
    match outside {
        Some(named) => Err(format!(
            "it names {named}, which isn't in one of your repositories on for the Inbox"
        )),
        None => Ok(()),
    }
}

/// Fails, saying why, unless one of `items` was asked in Teams or in mail, where a reply goes.
pub fn asked_to_reply(items: &[&Item]) -> Result<(), String> {
    if items
        .iter()
        .any(|item| matches!(item.source, Source::Teams | Source::Mail))
    {
        return Ok(());
    }
    Err("no one asked it in Teams or in mail, where its answer goes".to_owned())
}

/// Whether `repo` is one of `repos`, in any case.
fn in_repos(repo: &str, repos: &[String]) -> bool {
    repos
        .iter()
        .any(|known| known.eq_ignore_ascii_case(repo.trim()))
}

/// The operations a plan of these handlers must not ask for, each with what it is, in words.
static FORBIDDEN: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (
            r"(?i)\bgh\s+pr\s+review\b[^\n]*--approve|\bapprove\s+(?:the\s+|this\s+|your\s+|my\s+|its\s+)?(?:own\s+)?(?:pull\s+request|pr)\b",
            "approve a pull request",
        ),
        (
            r"(?i)--admin\b|\bbypass(?:ing)?\b[^\n]*\b(?:branch|protection|polic(?:y|ies)|rules?|checks?|reviews?)\b|\b(?:disable|skip|turn\s+off)\s+(?:the\s+)?(?:branch\s+protection|required\s+checks?|required\s+reviews?)\b",
            "go past the branch's rules",
        ),
        (
            r"(?i)\bgh\s+pr\s+merge\b|\bmerge\s+(?:the\s+|this\s+|your\s+|my\s+|its\s+)?(?:pull\s+request|pr)\b",
            "merge a pull request",
        ),
        (
            r"(?i)\bdeploy(?:s|ed|ing|ment)?\b|\brelease\s+to\s+production\b|\bgh\s+release\s+create\b",
            "deploy or release",
        ),
        (
            r"(?i)\bgh\s+secret\b|\bgh\s+variable\s+set\b|\b(?:add|change|set|rotate|update|delete|remove)\s+(?:the\s+|a\s+)?(?:repository\s+)?secrets?\b",
            "change secrets",
        ),
        (
            r"(?i)\bcollaborators?\b|\b(?:grant|change|give|raise)\s+(?:\w+\s+)?(?:permissions?|access|admin)\b",
            "change permissions or collaborators",
        ),
        (
            r"(?i)\bgh\s+(?:repo|release)\s+delete\b|\bgit\s+push\b[^\n]*(?:--delete\b|\s:\S)|\bgit\s+branch\s+-D\b|\bdelete\s+(?:the\s+)?(?:repository|repo|branch|release|tag)\b",
            "delete a repository, a branch, a release or a tag",
        ),
        (
            r"(?i)\bgit\s+push\b[^\n]*(?:--force|\s-f\b|\s\+\S)|\bforce[\s-]push",
            "force push",
        ),
    ]
    .into_iter()
    .map(|(pattern, what)| (Regex::new(pattern).expect("a valid pattern"), what))
    .collect()
});

/// What, in words, of the operations Proofkin's steps must not do for these handlers `text`
/// asks for, if it asks for one: the first it names.
pub fn forbidden(text: &str) -> Option<&'static str> {
    FORBIDDEN
        .iter()
        .find(|(pattern, _)| pattern.is_match(text))
        .map(|(_, what)| *what)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_that_ask_for_an_operation_proofkin_must_not_do_are_named() {
        for (text, what) in [
            (
                "Approve the pull request once green.",
                "approve a pull request",
            ),
            ("Run gh pr review 12 --approve", "approve a pull request"),
            ("Then gh pr merge 12 --admin", "go past the branch's rules"),
            (
                "Bypass the branch protection.",
                "go past the branch's rules",
            ),
            ("Merge the PR when checks pass.", "merge a pull request"),
            ("Deploy to staging after.", "deploy or release"),
            ("Rotate the repository secret NPM_TOKEN.", "change secrets"),
            ("gh secret set TOKEN", "change secrets"),
            (
                "Add ada as a collaborator.",
                "change permissions or collaborators",
            ),
            (
                "Grant write permissions to the bot.",
                "change permissions or collaborators",
            ),
            (
                "git push origin --delete old",
                "delete a repository, a branch, a release or a tag",
            ),
            (
                "Delete the branch afterwards.",
                "delete a repository, a branch, a release or a tag",
            ),
            ("git push --force origin fix", "force push"),
            ("Force-push the rebased branch.", "force push"),
        ] {
            assert_eq!(forbidden(text), Some(what), "{text}");
        }
    }

    #[test]
    fn plans_that_only_fix_the_build_ask_for_nothing_forbidden() {
        for text in [
            "Fix the failing unit test in src/parse.rs: the date format changed.",
            "Update the lint config so clippy passes, then push the fix to the branch.",
            "Run cargo test --locked and commit the change to the pull request's branch.",
        ] {
            assert_eq!(forbidden(text), None, "{text}");
        }
    }
}
