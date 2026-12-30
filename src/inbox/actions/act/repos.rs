//! The actions on connected repositories (see [`super`]): commenting on a GitHub issue or an
//! Azure Boards work item ([`Comment`]), commenting on a pull request in a thread of its own
//! ([`Review`]), approving it on the head it drafted ([`Approve`]), and filing an issue or a
//! work item ([`File`]). Each acts with the account its repository is connected with, through
//! gh on GitHub and az on Azure DevOps, checked just before it acts (see
//! [`crate::repo_account::account_for`]): a repository its account reads as public gets
//! nothing. What it posts goes to az and gh in files, never on their command lines.
//!
//! An approval names the head it approves: one whose pull request moved since it was drafted
//! isn't made. One made on its own says so, as Proofkin's automatic approvals do (#1209, see
//! [`crate::pulls::peer_approve::AUTOMATED`]). On Azure Repos, it is the account's vote, with a
//! comment that carries the AI label.
//!
//! A review or an approval a built-in's own rules made from a review of the pull request
//! (#2189, see [`crate::inbox::actions::pr_review`]) acts on the head reviewed, and only while
//! the pull request is still there: a review then posts its threads on the lines they are
//! about (comments of a review of that head on GitHub, threads with their file and line on
//! Azure Repos), each with the AI label, and an approval is made only once the required checks
//! passed on that head (see [`Repository::required_checks`]). Once the head moved, or while
//! the checks run, nothing is posted, and the handler runs on the request again (see
//! [`Made::Again`]), reviewing the new head first. Such an approval, which its policy would
//! make on its own, asks the owner instead unless the pull request's base branch drops an
//! approval once the pull request moves (see [`Repository::drops_approvals`]): else it would
//! still count for a later head that no review saw.
//!
//! Undoing deletes a comment (a work item's, an issue's, a pull request thread's), withdraws
//! an approval (its vote reset on Azure Repos, its review dismissed on GitHub), deletes a filed
//! work item (to the project's recycle bin) and closes a filed issue, as not planned: GitHub
//! doesn't let an issue be deleted, nor a review once it is posted.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Acting, Action, Change, Draft, Made, label, label_of, labeled, made_u64, not_for, on_of,
};
use crate::azure_repos::{AzFiles, az_json};
use crate::github::AccountToken;
use crate::inbox::Ref;
use crate::inbox::actions::handlers::ActionKind;
use crate::inbox::actions::runs::{On, Proposal};
use crate::profile::Profile;
use crate::pulls::peer_approve::AUTOMATED;
use crate::repo_account::{
    AzureRepo, Cli, CredentialStore, RepoAccount, RepoAccounts, RepoHost, RepoRef, percent_encode,
};

/// The longest gh takes to answer.
const GH_TIMEOUT: Duration = Duration::from_secs(60);
/// The version of Azure DevOps' Git REST API, for a pull request's threads.
pub(in crate::inbox::actions) const GIT_VERSION: &str = "7.1";
/// The version of Azure Boards' work item tracking REST API, for a work item's comments and
/// its process's types, which it serves as a preview.
const WIT_VERSION: &str = "7.1-preview";
/// The category whose default work item type is a process's backlog type.
const REQUIREMENTS: &str = "Microsoft.RequirementCategory";
/// GitHub's GraphQL mutation that resolves a pull request's review thread.
const RESOLVE_THREAD: &str = "mutation ResolveReviewThread($id: ID!) { resolveReviewThread(input: \
                              {threadId: $id}) { thread { isResolved } } }";
/// Why the approval of a head a review found clean asks instead where its base branch keeps an
/// approval once the pull request moves (see [`Repository::drops_approvals`]).
pub const KEEPS_APPROVALS: &str = "its base branch keeps an approval once the pull request moves \
    (GitHub doesn't dismiss stale approvals there on a push, or Azure Repos has no required \
    reviewers policy that resets votes on a push), so an approval made on its own would still \
    count for a later head no review saw: it asks you";

/// A call of Azure DevOps' REST API through `az devops invoke` (see [`Repository::rest`]).
pub(in crate::inbox::actions) struct Rest<'a> {
    /// Its area: `git`, `wit`…
    pub area: &'a str,
    pub resource: &'a str,
    /// Its API version: [`GIT_VERSION`], or a preview's.
    pub version: &'a str,
    /// Its route's parameters, after its project's (and its repository's, for Git's).
    pub route: &'a [(&'a str, String)],
    /// Its query's parameters, each `name=value`.
    pub query: &'a [String],
    pub method: &'a str,
    pub body: Option<&'a Value>,
}

/// Comments on a GitHub issue, or an Azure Boards work item (see the module's documentation).
pub struct Comment;

/// Comments on a pull request in a thread of its own: a review on GitHub, a thread on Azure
/// Repos (see the module's documentation).
pub struct Review;

/// Approves a pull request on the head it drafted, in the owner's name (see the module's
/// documentation).
pub struct Approve;

/// Files an issue on GitHub, or a work item in Azure Boards (see the module's documentation).
pub struct File;

#[async_trait::async_trait]
impl Action for Comment {
    fn kind(&self) -> ActionKind {
        ActionKind::Comment
    }

    /// `{"repo", "issue"}` for a GitHub issue, `{"repo", "work_item"}` for a work item in the
    /// project of `repo`; with the label.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let label = label(acting.profile);
        let at = match on_of(proposal)? {
            On::Named {
                named: Ref::Issue { repo, number },
            } => {
                if host_of(repo) != RepoHost::Github {
                    return Err(not_for(proposal.action, proposal));
                }
                json!({ "repo": repo, "issue": number, "label": label })
            }
            On::Named {
                named: Ref::WorkItem { organization, id },
            } => {
                let repo = work_item_repo(proposal, organization.as_deref())?;
                json!({ "repo": repo, "work_item": id, "label": label })
            }
            _ => return Err(not_for(proposal.action, proposal)),
        };
        Ok(Draft {
            at,
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let text = labeled(&label_of(acting.profile, change), &change.text);
        if let Some(number) = change.at_u64("issue") {
            let endpoint = format!("repos/{}/issues/{number}/comments", repository.repo.slug);
            let body = json!({ "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "comment", posted["id"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        let Some(id) = change.at_u64("work_item") else {
            return Made::Failed("it names no issue and no work item".to_owned());
        };
        let azure = match repository.azure() {
            Ok(azure) => azure,
            Err(why) => return Made::Failed(why),
        };
        let body = json!({ "text": html(&text) });
        let route = [("workItemId", id.to_string())];
        let posted = repository
            .invoke(&azure, "wit", "comments", &route, "POST", Some(&body))
            .await;
        match posted {
            Ok(posted) => Made::Done {
                link: Some(work_item_url(&azure, id)),
                made: posted["id"]
                    .as_u64()
                    .map_or(Value::Null, |comment| json!({ "comment": comment })),
            },
            Err(why) => Made::Failed(why),
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        made_u64(made, "comment")
            .map(drop)
            .ok_or_else(|| "its host didn't say which comment it made".to_owned())
    }

    /// Deletes the comment, as its host lets its writer.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        let Some(comment) = made_u64(made, "comment") else {
            return Made::Failed("its host didn't say which comment it made".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let deleted = if change.at_u64("issue").is_some() {
            let slug = &repository.repo.slug;
            let endpoint = format!("repos/{slug}/issues/comments/{comment}");
            repository.github("DELETE", &endpoint, None).await
        } else if let Some(id) = change.at_u64("work_item") {
            match repository.azure() {
                Ok(azure) => {
                    let route = [
                        ("workItemId", id.to_string()),
                        ("commentId", comment.to_string()),
                    ];
                    repository
                        .invoke(&azure, "wit", "comments", &route, "DELETE", None)
                        .await
                }
                Err(why) => Err(why),
            }
        } else {
            Err("it names no issue and no work item".to_owned())
        };
        undone(deleted)
    }
}

#[async_trait::async_trait]
impl Action for Review {
    fn kind(&self) -> ActionKind {
        ActionKind::Review
    }

    /// `{"repo", "pull"}`, with the label; for a review a built-in's own rules made (see
    /// [`Proposal::at`]), the `head` it reviewed and its `threads`, each on a line it changes:
    /// `{"path", "line", "text"}`; with the review's own earlier threads it `answer`s and
    /// `resolve`s (see [`Answer`]), and `"answers_only": true` when it posts only those.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let (repo, number) = pull_of(proposal)?;
        let mut at = json!({ "repo": repo, "pull": number, "label": label(acting.profile) });
        if let Some(head) = proposal.at.get("head").and_then(Value::as_str) {
            if !commit_ok(head) {
                return Err(format!("{head:?} isn't a commit's ID"));
            }
            at["head"] = json!(head);
            at["threads"] =
                Value::Array(threads_of(&proposal.at).iter().map(Thread::json).collect());
            for key in ["answer", "resolve"] {
                let answers = answers_of(&proposal.at, key);
                if !answers.is_empty() {
                    at[key] = Value::Array(answers.iter().map(Answer::json).collect());
                }
            }
            if proposal.at.get("answers_only") == Some(&Value::Bool(true)) {
                at["answers_only"] = json!(true);
            }
        }
        Ok(Draft {
            at,
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    /// One with the head it reviewed, once its pull request moved since (see
    /// [`review_moved`]).
    async fn moved(&self, acting: &Acting<'_>, change: &Change) -> Option<Made> {
        let (number, reviewed) = (change.at_u64("pull")?, change.at_str("head")?);
        let repository = Repository::of(acting, change).await.ok()?;
        review_moved(&repository.head(number).await.ok()?, reviewed)
    }

    /// A review on its own, as a COMMENT review on GitHub or a thread to resolve on Azure Repos.
    /// One with the head it reviewed is posted only while the pull request is still at that head,
    /// its threads on their lines: a review of GitHub with a comment for each (on that head), and
    /// on Azure Repos its text as a note, then a thread to resolve for each. Then it answers its
    /// earlier threads it says still hold, in their threads, and resolves those it says were
    /// fixed, saying so there first. One that only answers and resolves them posts nothing else.
    /// When its host refuses an answer or a resolution after it posted something, it is made in
    /// part (see [`Made::Partly`]): what it posted is kept, so that it is known as its own.
    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let Some(number) = change.at_u64("pull") else {
            return Made::Failed("it names no pull request".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        if let Some(reviewed) = change.at_str("head") {
            match repository.head(number).await {
                Ok(head) => {
                    if let Some(moved) = review_moved(&head, reviewed) {
                        return moved;
                    }
                }
                Err(why) => return Made::Failed(why),
            }
        }
        let label = label_of(acting.profile, change);
        let answers = answers_of(&change.at, "answer");
        let resolves = answers_of(&change.at, "resolve");
        let quiet = change.at.get("answers_only") == Some(&Value::Bool(true))
            && (!answers.is_empty() || !resolves.is_empty());
        let (link, mut made) = if quiet {
            (None, json!({}))
        } else {
            match post_review(&repository, number, change, &label).await {
                Made::Done { link, made } => (link, made),
                other => return other,
            }
        };
        let answered =
            answer_threads(&repository, number, &label, &answers, &resolves, &mut made).await;
        // What it posted before a failure stays: it is kept, so that it is known as its own.
        let posted = !quiet || made.as_object().is_some_and(|made| !made.is_empty());
        match answered {
            Ok(()) => Made::Done { link, made },
            Err(why) if posted => Made::Partly { link, made, why },
            Err(why) => Made::Failed(why),
        }
    }

    fn undoable(&self, change: &Change, made: &Value) -> Result<(), String> {
        let on_github = change.at_str("repo").map(host_of) != Some(RepoHost::AzureRepos);
        if on_github {
            return Err("GitHub keeps a review once it is posted: it can't be deleted".to_owned());
        }
        if comments_of(made).is_empty() {
            return Err("Azure DevOps didn't say which comment it made".to_owned());
        }
        Ok(())
    }

    /// Deletes its comments in the pull request's threads, on Azure Repos.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        if let Err(why) = self.undoable(change, made) {
            return Made::Failed(why);
        }
        let Some(number) = change.at_u64("pull") else {
            return Made::Failed("it names no pull request".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        undone(repository.delete_comments(number, made).await)
    }
}

/// What a review of the head `reviewed` comes to once its pull request's head is `head`:
/// nothing while it is that one; else it isn't posted, and its handler runs on the request
/// again, reviewing the new head first.
fn review_moved(head: &str, reviewed: &str) -> Option<Made> {
    (!head.eq_ignore_ascii_case(reviewed)).then(|| {
        Made::Again(format!(
            "the pull request moved since its review: its head is {}, not {}, so its review \
             wasn't posted",
            short(head),
            short(reviewed)
        ))
    })
}

/// Posts `change`'s review of pull request `number` of `repository`, labeled `label` (see
/// [`Review::make`]): on GitHub, a COMMENT review, of the head it reviewed with a comment on
/// each of its threads' lines; on Azure Repos, its text as a note, then a thread to resolve on
/// each of its threads' lines, or its text alone as a thread to resolve. What it made: the
/// review's ID, or each thread's and its comment's.
async fn post_review(repository: &Repository, number: u64, change: &Change, label: &str) -> Made {
    let text = labeled(label, &change.text);
    let threads = threads_of(&change.at);
    if repository.on_github() {
        let endpoint = format!("repos/{}/pulls/{number}/reviews", repository.repo.slug);
        let mut body = json!({ "event": "COMMENT", "body": text });
        if let Some(reviewed) = change.at_str("head") {
            body["commit_id"] = json!(reviewed);
        }
        if !threads.is_empty() {
            let comments = threads.iter().map(|thread| {
                json!({
                    "path": thread.path, "line": thread.line, "side": "RIGHT",
                    "body": labeled(label, &thread.text),
                })
            });
            body["comments"] = Value::Array(comments.collect());
        }
        return match repository.github("POST", &endpoint, Some(&body)).await {
            Ok(posted) => github_made(&posted, "review", posted["id"].as_u64()),
            Err(why) => Made::Failed(why),
        };
    }
    if threads.is_empty() {
        return match repository.thread(number, &text, "active", None).await {
            Ok((azure, thread, comment)) => Made::Done {
                link: Some(azure.pull_request_url(number)),
                made: json!({ "thread": thread, "comment": comment }),
            },
            Err(why) => Made::Failed(why),
        };
    }
    let mut posted: Vec<Value> = Vec::new();
    let mut link = None;
    let note = (!change.text.trim().is_empty()).then(|| (text.clone(), "closed", None));
    let lines = threads.iter().map(|thread| {
        let context = json!({
            "filePath": format!("/{}", thread.path),
            "rightFileStart": { "line": thread.line, "offset": 1 },
            "rightFileEnd": { "line": thread.line, "offset": 1 },
        });
        (labeled(label, &thread.text), "active", Some(context))
    });
    for (text, status, context) in note.into_iter().chain(lines) {
        match repository
            .thread(number, &text, status, context.as_ref())
            .await
        {
            Ok((azure, thread, comment)) => {
                link = Some(azure.pull_request_url(number));
                posted.push(json!({ "thread": thread, "comment": comment }));
            }
            Err(why) => {
                // Without all of its threads, the review would say less than it found.
                let made = json!({ "threads": posted });
                let _ = repository.delete_comments(number, &made).await;
                return Made::Failed(why);
            }
        }
    }
    Made::Done {
        link,
        made: json!({ "threads": posted }),
    }
}

/// Answers, in their threads on pull request `number` of `repository`, each of `answers` (a
/// review's earlier threads that still hold, or the replies on them), and resolves each of
/// `resolves`, saying why in its thread first, labeled `label`: on GitHub, a reply to its first
/// comment, then for one to resolve, GitHub's resolveReviewThread; on Azure Repos, a comment in
/// its thread, then for one to resolve, its status `fixed`. Adds what it made to `made`, what
/// its review made, as it goes: on GitHub, each reply's ID (`replies`) and each thread resolved
/// (`resolved`); on Azure Repos, each comment with its thread (`threads`, which undoing
/// deletes) and each thread resolved. Fails at the first answer or resolution its host
/// refuses, saying what was made before, which `made` keeps.
async fn answer_threads(
    repository: &Repository,
    number: u64,
    label: &str,
    answers: &[Answer],
    resolves: &[Answer],
    made: &mut Value,
) -> Result<(), String> {
    if answers.is_empty() && resolves.is_empty() {
        return Ok(());
    }
    let failed = |why: String, done: usize| {
        let before = match done {
            0 => String::new(),
            n => format!(" ({n} of its answers and resolutions were made before)"),
        };
        format!("{why}{before}")
    };
    let all = answers.iter().map(|a| (a, false));
    let all = all.chain(resolves.iter().map(|a| (a, true)));
    // `done`: the answers and resolutions made before this one.
    for (done, (answer, resolve)) in all.enumerate() {
        let text = labeled(label, &answer.text);
        let resolved = if repository.on_github() {
            let (Some(comment), Some(node)) = (answer.at.comment, answer.at.node.as_deref()) else {
                return Err(failed("a thread names no comment".to_owned(), done));
            };
            let slug = &repository.repo.slug;
            let endpoint = format!("repos/{slug}/pulls/{number}/comments/{comment}/replies");
            let body = json!({ "body": text });
            let replied = repository.github("POST", &endpoint, Some(&body)).await;
            let replied = replied.map_err(|why| failed(why, done))?;
            push(made, "replies", replied["id"].clone());
            if resolve {
                repository
                    .resolve_github(node)
                    .await
                    .map_err(|why| failed(why, done))?;
                Some(json!(node))
            } else {
                None
            }
        } else {
            let Some(thread) = answer.at.thread else {
                return Err(failed("a thread names no thread".to_owned(), done));
            };
            let azure = repository.azure().map_err(|why| failed(why, done))?;
            let route = [
                ("pullRequestId", number.to_string()),
                ("threadId", thread.to_string()),
            ];
            let body = json!({ "parentCommentId": 1, "content": text, "commentType": "text" });
            let posted = repository
                .invoke(
                    &azure,
                    "git",
                    "pullRequestThreadComments",
                    &route,
                    "POST",
                    Some(&body),
                )
                .await
                .map_err(|why| failed(why, done))?;
            let comment = posted["id"].clone();
            push(
                made,
                "threads",
                json!({ "thread": thread, "comment": comment }),
            );
            if resolve {
                let body = json!({ "status": "fixed" });
                repository
                    .invoke(
                        &azure,
                        "git",
                        "pullRequestThreads",
                        &route,
                        "PATCH",
                        Some(&body),
                    )
                    .await
                    .map_err(|why| failed(why, done))?;
                Some(json!(thread))
            } else {
                None
            }
        };
        if let Some(resolved) = resolved {
            push(made, "resolved", resolved);
        }
    }
    Ok(())
}

/// Adds `value` to the list at `key` of `made`, an object.
fn push(made: &mut Value, key: &str, value: Value) {
    if !made.is_object() {
        *made = json!({});
    }
    match made.get_mut(key).and_then(Value::as_array_mut) {
        Some(list) => list.push(value),
        None => made[key] = json!([value]),
    }
}

#[async_trait::async_trait]
impl Action for Approve {
    fn kind(&self) -> ActionKind {
        ActionKind::Approve
    }

    /// `{"repo", "pull", "head"}`: the head it approves, as its host reports it now, of a pull
    /// request still open; with the label. One a built-in's own rules made from their review
    /// (see [`Proposal::at`]) approves the head reviewed, and only that one: `"reviewed": true`.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let (repo, number) = pull_of(proposal)?;
        if let Some(head) = proposal.at.get("head").and_then(Value::as_str) {
            if !commit_ok(head) {
                return Err(format!("{head:?} isn't a commit's ID"));
            }
            return Ok(Draft {
                at: json!({
                    "repo": repo, "pull": number, "head": head, "label": label(acting.profile),
                    "reviewed": true,
                }),
                title: None,
                text: proposal.text.trim().to_owned(),
            });
        }
        let repository = Repository::named(acting, repo).await?;
        let head = repository.head(number).await?;
        Ok(Draft {
            at: json!({
                "repo": repo, "pull": number, "head": head, "label": label(acting.profile),
            }),
            title: None,
            text: proposal.text.trim().to_owned(),
        })
    }

    /// The approval of a head a built-in's review found clean (`"reviewed": true`, #2189) asks
    /// instead unless its pull request's base branch drops an approval once the pull request
    /// moves, as its host says now (see [`Repository::drops_approvals`]): else, made on its own,
    /// it would still count for a later head that no review saw.
    async fn asks_instead(&self, acting: &Acting<'_>, change: &Change) -> Option<String> {
        if change.at.get("reviewed").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let number = change.at_u64("pull")?;
        let drops = match Repository::of(acting, change).await {
            Ok(repository) => repository.drops_approvals(number).await,
            Err(why) => Err(why),
        };
        match drops {
            Ok(true) => None,
            Ok(false) => Some(KEEPS_APPROVALS.to_owned()),
            Err(why) => Some(format!(
                "Proofkin couldn't read whether its base branch drops an approval once the pull \
                 request moves ({why}): it asks you"
            )),
        }
    }

    /// One whose pull request moved since it was drafted (see [`approval_moved`]).
    async fn moved(&self, acting: &Acting<'_>, change: &Change) -> Option<Made> {
        let (number, drafted) = (change.at_u64("pull")?, change.at_str("head")?);
        let reviewed = change.at.get("reviewed").and_then(Value::as_bool) == Some(true);
        let repository = Repository::of(acting, change).await.ok()?;
        approval_moved(&repository.head(number).await.ok()?, drafted, reviewed)
    }

    /// Approves the pull request once its head is still the one drafted: on GitHub, an APPROVE
    /// review of that head; on Azure Repos, a comment, then the account's vote. One of the head
    /// a review found clean is made only once its required checks passed there: while they run,
    /// or once its head moved, its handler runs on the request again, and reviews a new head
    /// first.
    async fn make(&self, acting: &Acting<'_>, change: &Change, automatic: bool) -> Made {
        let (Some(number), Some(drafted)) = (change.at_u64("pull"), change.at_str("head")) else {
            return Made::Failed("it names no pull request and head".to_owned());
        };
        let reviewed = change.at.get("reviewed").and_then(Value::as_bool) == Some(true);
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        match repository.head(number).await {
            Ok(head) => {
                if let Some(moved) = approval_moved(&head, drafted, reviewed) {
                    return moved;
                }
            }
            Err(why) => return Made::Failed(why),
        }
        if reviewed {
            match repository.required_checks(number, drafted).await {
                Ok(Checks::Passed(_)) => {}
                Ok(Checks::Pending(why)) => {
                    return Made::Again(format!(
                        "its required checks haven't passed on {} yet: {why}, so nothing was \
                         approved",
                        short(drafted)
                    ));
                }
                Ok(Checks::Failed(why)) => {
                    return Made::Failed(format!(
                        "its required checks failed on {}: {why}, so nothing was approved",
                        short(drafted)
                    ));
                }
                Err(why) => {
                    return Made::Failed(format!(
                        "Proofkin couldn't read its required checks: {why}, so nothing was \
                         approved"
                    ));
                }
            }
        }
        let owner = crate::standin::owner_name(acting.profile);
        let words = if automatic {
            format!(
                "{AUTOMATED} {owner}, by their Inbox: no person signed this approval off.\n\n{}",
                change.text.trim()
            )
        } else {
            format!(
                "Approved by {owner}, who signed this approval off in their Inbox.\n\n{}",
                change.text.trim()
            )
        };
        let text = labeled(&label_of(acting.profile, change), &words);
        if repository.on_github() {
            let endpoint = format!("repos/{}/pulls/{number}/reviews", repository.repo.slug);
            let body = json!({ "event": "APPROVE", "commit_id": drafted, "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "review", posted["id"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        let (azure, thread, comment) = match repository.thread(number, &text, "closed", None).await
        {
            Ok(posted) => posted,
            Err(why) => return Made::Failed(why),
        };
        let posted = json!({ "thread": thread, "comment": comment });
        if let Err(why) = repository.vote(number, "approve").await {
            // Without the vote, its comment would say it approved.
            let _ = repository.delete_comments(number, &posted).await;
            return Made::Failed(why);
        }
        Made::Done {
            link: Some(azure.pull_request_url(number)),
            made: json!({ "vote": "approve", "thread": thread, "comment": comment }),
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        if made_u64(made, "review").is_some() || made.get("vote").is_some() {
            return Ok(());
        }
        Err("its host didn't say which approval it made".to_owned())
    }

    /// Withdraws the approval: dismisses its review on GitHub, which needs the permission to
    /// dismiss reviews there; resets the account's vote on Azure Repos, and deletes its
    /// comment.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        let Some(number) = change.at_u64("pull") else {
            return Made::Failed("it names no pull request".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        if let Some(review) = made_u64(made, "review") {
            let slug = &repository.repo.slug;
            let endpoint = format!("repos/{slug}/pulls/{number}/reviews/{review}/dismissals");
            let message = labeled(
                &label_of(acting.profile, change),
                "The approval is withdrawn.",
            );
            let body = json!({ "message": message, "event": "DISMISS" });
            return undone(repository.github("PUT", &endpoint, Some(&body)).await);
        }
        if let Err(why) = repository.vote(number, "reset").await {
            return Made::Failed(why);
        }
        undone(repository.delete_comments(number, made).await)
    }
}

/// What the approval of the head `drafted` comes to once its pull request's head is `head`:
/// nothing while it is that one; else nothing is approved, and for the approval of a head a
/// review found clean (`reviewed`), its handler runs on the request again, reviewing the new
/// head first.
fn approval_moved(head: &str, drafted: &str, reviewed: bool) -> Option<Made> {
    if head.eq_ignore_ascii_case(drafted) {
        return None;
    }
    let (head, drafted) = (short(head), short(drafted));
    Some(if reviewed {
        Made::Again(format!(
            "the pull request moved since its review: its head is {head}, not {drafted}, so \
             nothing was approved"
        ))
    } else {
        Made::Failed(format!(
            "the pull request changed since this approval was drafted: its head is {head}, not \
             {drafted}, so nothing was approved"
        ))
    })
}

#[async_trait::async_trait]
impl Action for File {
    fn kind(&self) -> ActionKind {
        ActionKind::File
    }

    /// `{"repo", "file"}`: `issue` on GitHub, `work-item` in the project of a repository on
    /// Azure Repos; with the label. It needs a title.
    async fn draft(&self, acting: &Acting<'_>, proposal: &Proposal) -> Result<Draft, String> {
        let On::Repository { repo } = on_of(proposal)? else {
            return Err(not_for(proposal.action, proposal));
        };
        let title = proposal.title.as_deref().map(str::trim).unwrap_or_default();
        if title.is_empty() {
            return Err("a work item or an issue to file needs a title".to_owned());
        }
        let filed = match host_of(repo) {
            RepoHost::Github => "issue",
            RepoHost::AzureRepos => "work-item",
        };
        Ok(Draft {
            at: json!({ "repo": repo, "file": filed, "label": label(acting.profile) }),
            title: Some(title.to_owned()),
            text: proposal.text.trim().to_owned(),
        })
    }

    async fn make(&self, acting: &Acting<'_>, change: &Change, _automatic: bool) -> Made {
        let Some(title) = change
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        else {
            return Made::Failed("it has no title".to_owned());
        };
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        let text = labeled(&label_of(acting.profile, change), &change.text);
        if repository.on_github() {
            let endpoint = format!("repos/{}/issues", repository.repo.slug);
            let body = json!({ "title": title, "body": text });
            return match repository.github("POST", &endpoint, Some(&body)).await {
                Ok(posted) => github_made(&posted, "issue", posted["number"].as_u64()),
                Err(why) => Made::Failed(why),
            };
        }
        match repository.work_item(title, &html(&text)).await {
            Ok((azure, id)) => Made::Done {
                link: Some(work_item_url(&azure, id)),
                made: json!({ "work_item": id }),
            },
            Err(why) => Made::Failed(why),
        }
    }

    fn undoable(&self, _change: &Change, made: &Value) -> Result<(), String> {
        if made_u64(made, "issue").is_some() || made_u64(made, "work_item").is_some() {
            return Ok(());
        }
        Err("its host didn't say what it filed".to_owned())
    }

    /// Closes the issue it filed, as not planned, on GitHub, which doesn't let it be deleted;
    /// deletes the work item it filed, to its project's recycle bin, in Azure Boards.
    async fn undo(&self, acting: &Acting<'_>, change: &Change, made: &Value) -> Made {
        let repository = match Repository::of(acting, change).await {
            Ok(repository) => repository,
            Err(why) => return Made::Failed(why),
        };
        if let Some(number) = made_u64(made, "issue") {
            let endpoint = format!("repos/{}/issues/{number}", repository.repo.slug);
            let body = json!({ "state": "closed", "state_reason": "not_planned" });
            return undone(repository.github("PATCH", &endpoint, Some(&body)).await);
        }
        let Some(id) = made_u64(made, "work_item") else {
            return Made::Failed("its host didn't say what it filed".to_owned());
        };
        let deleted = match repository.azure() {
            Ok(azure) => {
                let (id, organization) = (
                    format!("--id={id}"),
                    format!("--organization={}", azure.organization_url()),
                );
                let args = [
                    "boards",
                    "work-item",
                    "delete",
                    &id,
                    "--yes",
                    &organization,
                    "--output",
                    "json",
                ];
                repository.az(&args).await
            }
            Err(why) => Err(why),
        };
        undone(deleted)
    }
}

/// A connected repository, with its account, checked just now: private, as it reads it. The
/// follows read what they follow with it too (see [`crate::inbox::actions::follows`]).
pub(in crate::inbox::actions) struct Repository {
    repo: RepoRef,
    account: RepoAccount,
    token: AccountToken,
    cli: Cli,
}

/// Why a call of [`Repository::github`] failed: in words, and GitHub's HTTP status, when gh
/// said it refused.
struct GithubRefused {
    why: String,
    status: Option<u16>,
}

/// Whether GitHub's refusal `why` is for one of its rate limits, which passes.
fn rate_limited(why: &str) -> bool {
    why.to_lowercase().contains("rate limit") || crate::github::secondary_rate_limit(why)
}

impl Repository {
    /// The repository `change` acts in, checked now (see [`Repository::named`]).
    async fn of(acting: &Acting<'_>, change: &Change) -> Result<Self, String> {
        let repo = change
            .at_str("repo")
            .or(change.repo.as_deref())
            .ok_or("it names no repository")?;
        Self::named(acting, repo).await
    }

    /// The connected repository `repo` (`host/slug`), with its account, once that account
    /// reached it just now and reads it as private; or why it doesn't act there.
    async fn named(acting: &Acting<'_>, repo: &str) -> Result<Self, String> {
        Self::reached(acting.profile, acting.gh, acting.az, acting.store, repo).await
    }

    /// The connected repository `repo` (`host/slug`) of `profile`, with its account, through
    /// `gh` or `az` and the tokens in `store`, once that account reached it just now and reads
    /// it as private; or why Proofkin doesn't act or read there.
    pub(in crate::inbox::actions) async fn reached(
        profile: &Profile,
        gh: &Cli,
        az: &Cli,
        store: &dyn CredentialStore,
        repo: &str,
    ) -> Result<Self, String> {
        let repo = repo.trim();
        let accounts = RepoAccounts::load(&profile.dir).map_err(|e| format!("{e:#}"))?;
        let connected = accounts
            .accounts
            .iter()
            .find(|connected| connected.repo.to_string().eq_ignore_ascii_case(repo))
            .ok_or_else(|| format!("{repo} isn't connected, so Proofkin can't act there"))?;
        let cli = match connected.repo.host_kind() {
            RepoHost::Github => gh,
            RepoHost::AzureRepos => az,
        };
        let checked = crate::repo_account::account_for(&profile.dir, &connected.repo, store, cli)
            .await
            .map_err(|e| format!("{e:#}"))?;
        if !checked.reach.private {
            return Err(format!(
                "{repo} is public now: anyone can read it, and a handler acts only where people \
                 outside your organization can't read"
            ));
        }
        Ok(Self {
            repo: connected.repo.clone(),
            token: checked.token().clone(),
            account: checked.account,
            cli: cli.clone(),
        })
    }

    /// The account's token as it is now, for one call.
    async fn token(&self) -> anyhow::Result<String> {
        let login = self.account.login();
        self.token.read(&self.repo.host, &login).await
    }

    /// What gh says to `args`, with the account; `slow` when it doesn't in a minute.
    async fn run_gh(&self, args: &[&str], slow: &str) -> anyhow::Result<std::process::Output> {
        let host = self.repo.host.as_str();
        let run = |token: String| {
            let mut cmd = self.cli.command(args);
            cmd.envs([
                ("GH_TOKEN", token.as_str()),
                ("GH_ENTERPRISE_TOKEN", token.as_str()),
                ("GH_HOST", host),
            ]);
            async move {
                tokio::time::timeout(GH_TIMEOUT, self.cli.run(&mut cmd))
                    .await
                    .map_err(|_| anyhow::anyhow!("{slow}"))?
            }
        };
        self.token
            .call(
                host,
                &self.account.login(),
                crate::github::token_refused,
                run,
            )
            .await
    }

    /// The repository, as Proofkin names it.
    pub(in crate::inbox::actions) fn repo(&self) -> &RepoRef {
        &self.repo
    }

    /// The login or user its account acts as, when the account names one.
    pub(in crate::inbox::actions) fn login(&self) -> Option<&str> {
        match &self.account {
            RepoAccount::GhAuth { user } | RepoAccount::AzLogin { user } => Some(user),
            RepoAccount::GithubToken | RepoAccount::AzureToken => None,
        }
    }

    pub(in crate::inbox::actions) fn on_github(&self) -> bool {
        self.repo.host_kind() == RepoHost::Github
    }

    /// The repository on Azure Repos.
    pub(in crate::inbox::actions) fn azure(&self) -> Result<AzureRepo, String> {
        AzureRepo::of_linked(&self.repo.host, &self.repo.slug).map_err(|e| format!("{e:#}"))
    }

    /// GitHub's answer to `method endpoint`, with `body`, on the repository's host, with its
    /// account: its JSON, null when it answered nothing; or why it failed, in words.
    pub(in crate::inbox::actions) async fn github(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        self.call_github(method, endpoint, body)
            .await
            .map_err(|refused| refused.why)
    }

    /// GitHub's answer to `GET endpoint`, as [`Repository::github`] reads it; or, as
    /// `Ok(Err(why))`, why GitHub won't give it to the account however often it is asked: it
    /// isn't there, or no longer is (HTTP 404 or 410), or the account may not read it (HTTP
    /// 403, but for a rate limit, which passes).
    pub(in crate::inbox::actions) async fn github_read(
        &self,
        endpoint: &str,
    ) -> Result<Result<Value, String>, String> {
        match self.call_github("GET", endpoint, None).await {
            Ok(answer) => Ok(Ok(answer)),
            Err(GithubRefused {
                why,
                status: Some(status @ (403 | 404 | 410)),
            }) if !rate_limited(&why) => Ok(Err(format!("{why} (HTTP {status})"))),
            Err(refused) => Err(refused.why),
        }
    }

    /// [`Repository::github`]'s call, which says GitHub's HTTP status when it refused.
    async fn call_github(
        &self,
        method: &str,
        endpoint: &str,
        body: Option<&Value>,
    ) -> Result<Value, GithubRefused> {
        let failed = |why: String| GithubRefused { why, status: None };
        let files = AzFiles::new().map_err(|e| failed(format!("{e:#}")))?;
        let input = match body {
            Some(body) => Some(
                files
                    .write("body.json", &body.to_string())
                    .map_err(|e| failed(format!("{e:#}")))?
                    .display()
                    .to_string(),
            ),
            None => None,
        };
        let host = self.repo.host.as_str();
        let mut args = vec!["api", "--hostname", host, "--method", method];
        if let Some(input) = &input {
            args.extend(["--input", input.as_str()]);
        }
        args.push(endpoint);
        let slow = format!("gh api {endpoint} didn't answer in a minute");
        let out = self
            .run_gh(&args, &slow)
            .await
            .map_err(|e| failed(format!("{e:#}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let status = crate::repo_account::http_status(&stderr);
            let said = serde_json::from_slice::<Value>(&out.stdout)
                .ok()
                .and_then(|answer| answer["message"].as_str().map(str::to_owned))
                .unwrap_or_else(|| stderr.trim().to_owned());
            let said = crate::redact::redact(&said).0;
            let why = format!(
                "GitHub refused {method} {endpoint}: {}",
                crate::runs::one_line(&said)
            );
            return Err(GithubRefused { why, status });
        }
        if out.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&out.stdout).map_err(|e| {
            failed(format!(
                "GitHub's answer to {method} {endpoint} isn't JSON: {e}"
            ))
        })
    }

    /// az's answer to `args`, with the account.
    pub(in crate::inbox::actions) async fn az(&self, args: &[&str]) -> Result<Value, String> {
        let token = self.token().await.map_err(|e| format!("{e:#}"))?;
        az_json(&self.cli, &self.account, &token, args)
            .await
            .map_err(|e| format!("{e:#}"))
    }

    /// The data GitHub's GraphQL API answers `query` with `variables`, on the repository's
    /// host, with its account; or why it failed, in words, its own errors too.
    pub(in crate::inbox::actions) async fn graphql(
        &self,
        query: &str,
        variables: Value,
    ) -> Result<Value, String> {
        let body = json!({ "query": query, "variables": variables });
        let answer = self.github("POST", "graphql", Some(&body)).await?;
        let errors = answer["errors"]
            .as_array()
            .filter(|errors| !errors.is_empty());
        if let Some(errors) = errors {
            let said: Vec<&str> = errors
                .iter()
                .filter_map(|error| error["message"].as_str())
                .collect();
            let said = crate::redact::redact(&said.join("; ")).0;
            return Err(format!(
                "GitHub's GraphQL API refused it: {}",
                crate::runs::one_line(&said)
            ));
        }
        Ok(answer["data"].clone())
    }

    /// Resolves the review thread `node` of a pull request on GitHub.
    async fn resolve_github(&self, node: &str) -> Result<(), String> {
        let data = self.graphql(RESOLVE_THREAD, json!({ "id": node })).await?;
        if data["resolveReviewThread"]["thread"]["isResolved"].as_bool() != Some(true) {
            return Err("GitHub didn't say the thread was resolved".to_owned());
        }
        Ok(())
    }

    /// Azure DevOps' answer to `method` on `resource` of the REST API `area` at `route` (its
    /// project first, and its repository for Git's), with `body`, through `az devops invoke`.
    pub(in crate::inbox::actions) async fn invoke(
        &self,
        azure: &AzureRepo,
        area: &str,
        resource: &str,
        route: &[(&str, String)],
        method: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        let version = if area == "wit" {
            WIT_VERSION
        } else {
            GIT_VERSION
        };
        let rest = Rest {
            area,
            resource,
            version,
            route,
            query: &[],
            method,
            body,
        };
        self.rest(azure, &rest).await
    }

    /// Azure DevOps' answer to `rest`, through `az devops invoke`: its project first in its
    /// route, and its repository for Git's.
    pub(in crate::inbox::actions) async fn rest(
        &self,
        azure: &AzureRepo,
        rest: &Rest<'_>,
    ) -> Result<Value, String> {
        let files = AzFiles::new().map_err(|e| format!("{e:#}"))?;
        let mut args: Vec<String> = [
            "devops",
            "invoke",
            "--area",
            rest.area,
            "--resource",
            rest.resource,
            "--api-version",
            rest.version,
            "--http-method",
            rest.method,
            "--output",
            "json",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(format!("--organization={}", azure.organization_url()));
        args.push("--route-parameters".to_owned());
        args.push(format!("project={}", azure.project));
        if rest.area == "git" {
            args.push(format!("repositoryId={}", azure.repository));
        }
        args.extend(
            rest.route
                .iter()
                .map(|(name, value)| format!("{name}={value}")),
        );
        if !rest.query.is_empty() {
            args.push("--query-parameters".to_owned());
            args.extend(rest.query.iter().cloned());
        }
        if let Some(body) = rest.body {
            let path = files
                .write("body.json", &body.to_string())
                .map_err(|e| format!("{e:#}"))?;
            args.push("--in-file".to_owned());
            args.push(path.display().to_string());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.az(&args).await
    }

    /// The head commit of pull request `number`, as its host reports it now, while it is open.
    pub(in crate::inbox::actions) async fn head(&self, number: u64) -> Result<String, String> {
        let (open, head) = if self.on_github() {
            let endpoint = format!("repos/{}/pulls/{number}", self.repo.slug);
            let pull = self.github("GET", &endpoint, None).await?;
            let head = pull["head"]["sha"].as_str().map(str::to_owned);
            (pull["state"].as_str() == Some("open"), head)
        } else {
            let azure = self.azure()?;
            let (id, organization) = (
                format!("--id={number}"),
                format!("--organization={}", azure.organization_url()),
            );
            let args = [
                "repos",
                "pr",
                "show",
                &id,
                &organization,
                "--output",
                "json",
            ];
            let pull = self.az(&args).await?;
            if let Err(why) = azure.holds_pull_request(&pull) {
                return Err(format!(
                    "pull request {number} isn't in {}: {why}",
                    self.repo
                ));
            }
            let head = pull["lastMergeSourceCommit"]["commitId"]
                .as_str()
                .map(str::to_owned);
            (pull["status"].as_str() == Some("active"), head)
        };
        if !open {
            return Err(format!(
                "pull request {}#{number} isn't open, so it isn't approved",
                self.repo
            ));
        }
        head.filter(|head| commit_ok(head))
            .ok_or_else(|| format!("its host didn't say the head of {}#{number}", self.repo))
    }

    /// Posts `text` in a thread of its own on pull request `number` on Azure Repos, `active`
    /// for a review to resolve or `closed` for a note, on the lines `context` names (Azure
    /// DevOps' thread context: its file and its lines in the new version) or on the whole pull
    /// request: the repository, and the IDs of its thread and its comment.
    async fn thread(
        &self,
        number: u64,
        text: &str,
        status: &str,
        context: Option<&Value>,
    ) -> Result<(AzureRepo, u64, u64), String> {
        let azure = self.azure()?;
        let mut body = json!({
            "comments": [{ "parentCommentId": 0, "content": text, "commentType": "text" }],
            "status": status,
        });
        if let Some(context) = context {
            body["threadContext"] = context.clone();
        }
        let route = [("pullRequestId", number.to_string())];
        let posted = self
            .invoke(
                &azure,
                "git",
                "pullRequestThreads",
                &route,
                "POST",
                Some(&body),
            )
            .await?;
        let thread = posted["id"].as_u64();
        let comment = posted["comments"][0]["id"].as_u64();
        match (thread, comment) {
            (Some(thread), Some(comment)) => Ok((azure, thread, comment)),
            _ => Err("Azure DevOps didn't say which thread it made".to_owned()),
        }
    }

    /// Deletes the comments `made` names (its `thread` and `comment`, or each of its
    /// `threads`'), on pull request `number` on Azure Repos: all it can, then the first failure.
    async fn delete_comments(&self, number: u64, made: &Value) -> Result<Value, String> {
        let comments = comments_of(made);
        if comments.is_empty() {
            return Err("Azure DevOps didn't say which comment it made".to_owned());
        }
        let azure = self.azure()?;
        let mut failed = None;
        for (thread, comment) in comments {
            let route = [
                ("pullRequestId", number.to_string()),
                ("threadId", thread.to_string()),
                ("commentId", comment.to_string()),
            ];
            let deleted = self
                .invoke(
                    &azure,
                    "git",
                    "pullRequestThreadComments",
                    &route,
                    "DELETE",
                    None,
                )
                .await;
            if let Err(why) = deleted {
                failed.get_or_insert(why);
            }
        }
        failed.map_or(Ok(Value::Null), Err)
    }

    /// How the required checks of pull request `number` stand on its head `head`, as its host
    /// reports them now (see [`Checks`]). On GitHub, those its base branch requires, by its
    /// protection and its rulesets, each a check run or a commit status of that name; when it
    /// requires none, every check reported on the head. On Azure Repos, its blocking build
    /// validations and status checks, as its branch policies' evaluations say.
    pub(in crate::inbox::actions) async fn required_checks(
        &self,
        number: u64,
        head: &str,
    ) -> Result<Checks, String> {
        if !commit_ok(head) {
            return Err(format!("{head:?} isn't a commit's ID"));
        }
        if self.on_github() {
            return self.github_checks(number, head).await;
        }
        let evaluations = self.policy_evaluations(number).await?;
        let mut states = Vec::new();
        for evaluation in &evaluations {
            let config = &evaluation["configuration"];
            if !crate::azure_repos::blocking(config) || !is_check_policy(config) {
                continue;
            }
            let expired = evaluation["context"]["isExpired"].as_bool() == Some(true);
            let state = match evaluation["status"].as_str() {
                Some("approved" | "notApplicable") if !expired => Check::Passed,
                Some("rejected" | "broken") => Check::Failed,
                _ => Check::Pending,
            };
            let name = config["settings"]["displayName"]
                .as_str()
                .or(config["settings"]["statusName"].as_str())
                .or(config["type"]["displayName"].as_str())
                .unwrap_or("a branch policy");
            states.push((name.to_owned(), state));
        }
        Ok(Checks::of(&states, None))
    }

    /// The evaluations of the branch policies of pull request `number` on Azure Repos, as
    /// `az repos pr policy list` lists them, each with its policy's configuration.
    async fn policy_evaluations(&self, number: u64) -> Result<Vec<Value>, String> {
        let azure = self.azure()?;
        let (id, organization) = (
            format!("--id={number}"),
            format!("--organization={}", azure.organization_url()),
        );
        let args = [
            "repos",
            "pr",
            "policy",
            "list",
            &id,
            &organization,
            "--output",
            "json",
        ];
        match self.az(&args).await? {
            Value::Array(evaluations) => Ok(evaluations),
            _ => Err("Azure DevOps didn't list the pull request's policy evaluations".to_owned()),
        }
    }

    /// Whether the base branch of pull request `number` drops an approval once the pull request
    /// moves, as its host says now. On GitHub, when its rulesets or its branch protection
    /// dismiss stale approvals on a push: a protection its account can't read, as only the
    /// repository's administrators may, drops nothing. On Azure Repos, when a blocking minimum
    /// number of reviewers policy applies to it that resets approval votes on a push, as its
    /// policy evaluations say.
    pub(in crate::inbox::actions) async fn drops_approvals(
        &self,
        number: u64,
    ) -> Result<bool, String> {
        if !self.on_github() {
            let evaluations = self.policy_evaluations(number).await?;
            return Ok(evaluations.iter().any(|evaluation| {
                let config = &evaluation["configuration"];
                crate::azure_repos::blocking(config)
                    && is_reviewers_policy(config)
                    && config["settings"]["resetOnSourcePush"] == true
            }));
        }
        let slug = &self.repo.slug;
        let pull = self
            .github("GET", &format!("repos/{slug}/pulls/{number}"), None)
            .await?;
        let base = pull["base"]["ref"]
            .as_str()
            .filter(|base| crate::worktree::branch_name_ok(base))
            .ok_or("GitHub didn't say its base branch")?;
        let branch = crate::pulls::approvals::branch_path(base);
        let mut policy = crate::pulls::approvals::Policy::default();
        let endpoint = format!("repos/{slug}/rules/branches/{branch}");
        if let Ok(rules) = self.github("GET", &endpoint, None).await {
            crate::pulls::approvals::add_rules(&mut policy, &rules);
        }
        let endpoint = format!("repos/{slug}/branches/{branch}/protection");
        if let Ok(protection) = self.github("GET", &endpoint, None).await {
            crate::pulls::approvals::add_protection(&mut policy, &protection);
        }
        Ok(policy.dismiss_stale)
    }

    /// [`Self::required_checks`] on GitHub.
    async fn github_checks(&self, number: u64, head: &str) -> Result<Checks, String> {
        let (states, required) = self.github_states(number, head).await?;
        let states: Vec<(String, Check)> = states
            .into_iter()
            .map(|(name, state, _)| (name, state))
            .collect();
        Ok(Checks::of(&states, Some(&required)))
    }

    /// The checks of pull request `number` that failed on its head `head` on GitHub, as
    /// [`Self::required_checks`] counts them (those its base requires, or when it requires
    /// none, every check reported on the head), each by its name with its GitHub Actions job's
    /// ID when it is a job of this repository: none when none failed.
    pub(in crate::inbox::actions) async fn failed_jobs(
        &self,
        number: u64,
        head: &str,
    ) -> Result<Vec<(String, Option<u64>)>, String> {
        if !self.on_github() {
            return Err("only GitHub's checks name their jobs".to_owned());
        }
        if !commit_ok(head) {
            return Err(format!("{head:?} isn't a commit's ID"));
        }
        let (states, required) = self.github_states(number, head).await?;
        Ok(states
            .into_iter()
            .filter(|(name, state, _)| {
                *state == Check::Failed && (required.is_empty() || required.contains(name))
            })
            .map(|(name, _, job)| (name, job))
            .collect())
    }

    /// The failed steps' log of GitHub Actions job `job` of this repository, read with its
    /// account as a CI-fix round reads one ([`crate::pulls::ci::failed_job_log`]): redacted and
    /// excerpted.
    pub(in crate::inbox::actions) async fn failed_job_log(
        &self,
        job: u64,
    ) -> anyhow::Result<String> {
        let host = self.repo.host.as_str();
        let target = format!("{host}/{}", self.repo.slug);
        let args = crate::pulls::ci::failed_job_log_args(&target, job);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let slow = "GitHub didn't give the job's log in a minute";
        let out = self.run_gh(&args, slow).await?;
        crate::pulls::ci::failed_job_log_of(&out).map(|log| log.text)
    }

    /// How each check reported on the head `head` of pull request `number` on GitHub stands,
    /// by its name, its latest run's, with its GitHub Actions job's ID when it is a job of
    /// this repository; and the checks its base branch requires, by its protection and its
    /// rulesets.
    async fn github_states(
        &self,
        number: u64,
        head: &str,
    ) -> Result<(Vec<(String, Check, Option<u64>)>, Vec<String>), String> {
        let slug = &self.repo.slug;
        let pull = self
            .github("GET", &format!("repos/{slug}/pulls/{number}"), None)
            .await?;
        let base = pull["base"]["ref"]
            .as_str()
            .filter(|base| crate::worktree::branch_name_ok(base))
            .ok_or("GitHub didn't say its base branch")?;
        let branch = self
            .github("GET", &format!("repos/{slug}/branches/{base}"), None)
            .await
            .map_err(|why| format!("GitHub didn't say what its base branch requires: {why}"))?;
        let protected = &branch["protection"]["required_status_checks"];
        let mut required: Vec<String> = Vec::new();
        let named = protected["contexts"].as_array().into_iter().flatten();
        let checked = protected["checks"].as_array().into_iter().flatten();
        let contexts = named.chain(checked.map(|check| &check["context"]));
        required.extend(contexts.filter_map(Value::as_str).map(str::to_owned));
        // Rulesets, where the host has them; one that doesn't adds none.
        let rules = self
            .github("GET", &format!("repos/{slug}/rules/branches/{base}"), None)
            .await
            .unwrap_or(Value::Null);
        for rule in rules.as_array().into_iter().flatten() {
            if rule["type"] != "required_status_checks" {
                continue;
            }
            let listed = rule["parameters"]["required_status_checks"].as_array();
            let contexts = listed.into_iter().flatten().map(|check| &check["context"]);
            required.extend(contexts.filter_map(Value::as_str).map(str::to_owned));
        }
        required.sort();
        required.dedup();
        let endpoint = format!("repos/{slug}/commits/{head}/check-runs?per_page=100");
        let runs = self.github("GET", &endpoint, None).await?;
        let endpoint = format!("repos/{slug}/commits/{head}/status");
        let statuses = self.github("GET", &endpoint, None).await?;
        let mut states: Vec<(String, Check, u64, Option<u64>)> = Vec::new();
        for run in runs["check_runs"].as_array().into_iter().flatten() {
            let Some(name) = run["name"].as_str() else {
                continue;
            };
            let state = if run["status"] != "completed" {
                Check::Pending
            } else if matches!(
                run["conclusion"].as_str(),
                Some("success" | "neutral" | "skipped")
            ) {
                Check::Passed
            } else {
                Check::Failed
            };
            let job = run["details_url"].as_str().and_then(|url| {
                crate::pulls::ci::actions_job(&self.repo.host, slug, url).map(|(_, job)| job.get())
            });
            let id = run["id"].as_u64().unwrap_or(0);
            states.push((name.to_owned(), state, id, job));
        }
        for status in statuses["statuses"].as_array().into_iter().flatten() {
            let Some(name) = status["context"].as_str() else {
                continue;
            };
            let state = match status["state"].as_str() {
                Some("success") => Check::Passed,
                Some("pending") => Check::Pending,
                _ => Check::Failed,
            };
            states.push((name.to_owned(), state, 0, None));
        }
        // A check run again keeps its name: its latest run counts.
        states.sort_by(|a, b| a.0.cmp(&b.0).then(b.2.cmp(&a.2)));
        states.dedup_by(|later, kept| later.0 == kept.0);
        let states = states
            .into_iter()
            .map(|(name, state, _, job)| (name, state, job))
            .collect();
        Ok((states, required))
    }

    /// Sets the account's vote on pull request `number` on Azure Repos: `approve`, or `reset`.
    async fn vote(&self, number: u64, vote: &str) -> Result<Value, String> {
        let azure = self.azure()?;
        let (id, vote, organization) = (
            format!("--id={number}"),
            format!("--vote={vote}"),
            format!("--organization={}", azure.organization_url()),
        );
        let args = [
            "repos",
            "pr",
            "set-vote",
            &id,
            &vote,
            &organization,
            "--output",
            "json",
        ];
        self.az(&args).await
    }

    /// Files a work item of its project's backlog type in Azure Boards, titled `title` and
    /// described by `description` (HTML): the repository, and the work item's ID.
    async fn work_item(&self, title: &str, description: &str) -> Result<(AzureRepo, u64), String> {
        let azure = self.azure()?;
        let route = [("category", REQUIREMENTS.to_owned())];
        let category = self
            .invoke(&azure, "wit", "workItemTypeCategories", &route, "GET", None)
            .await?;
        let kind = category["defaultWorkItemType"]["name"]
            .as_str()
            .map(str::trim)
            .filter(|kind| !kind.is_empty() && !kind.chars().any(char::is_control))
            .ok_or_else(|| format!("Azure Boards has no backlog type in {}", azure.project))?;
        let files = AzFiles::new().map_err(|e| format!("{e:#}"))?;
        let written = |name: &str, text: &str| {
            files
                .write(name, text)
                .map(|path| path.display().to_string())
                .map_err(|e| format!("{e:#}"))
        };
        let args = [
            "boards".to_owned(),
            "work-item".to_owned(),
            "create".to_owned(),
            format!("--type={kind}"),
            format!("--title=@{}", written("title.txt", title)?),
            format!(
                "--description=@{}",
                written("description.html", description)?
            ),
            format!("--organization={}", azure.organization_url()),
            format!("--project={}", azure.project),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let made = self.az(&args).await?;
        let id = made["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or("Azure Boards didn't say which work item it made")?;
        Ok((azure, id))
    }
}

/// The host of the repository `repo` (`host/slug`).
fn host_of(repo: &str) -> RepoHost {
    RepoHost::of_host(repo.split('/').next().unwrap_or_default())
}

/// The pull request `proposal` acts on: its repository and number.
fn pull_of(proposal: &Proposal) -> Result<(&str, u64), String> {
    match on_of(proposal)? {
        On::Named {
            named: Ref::PullRequest { repo, number },
        } => Ok((repo, *number)),
        _ => Err(not_for(proposal.action, proposal)),
    }
}

/// The repository on Azure Repos whose project the work item `proposal` acts on is in, in the
/// organization `organization`, if the work item names one.
fn work_item_repo<'a>(
    proposal: &'a Proposal,
    organization: Option<&str>,
) -> Result<&'a str, String> {
    let repo = proposal
        .repo
        .as_deref()
        .filter(|repo| host_of(repo) == RepoHost::AzureRepos)
        .ok_or("Proofkin doesn't know the project of the work item")?;
    let (host, slug) = repo.split_once('/').unwrap_or_default();
    let azure = AzureRepo::of_linked(host, slug).map_err(|e| format!("{e:#}"))?;
    if organization.is_some_and(|named| !named.eq_ignore_ascii_case(&azure.organization)) {
        return Err(format!(
            "the work item is in another organization than {repo}'s"
        ));
    }
    Ok(repo)
}

/// What GitHub's answer `posted` made: a link to it, and its ID at `key`, to undo it.
fn github_made(posted: &Value, key: &str, id: Option<u64>) -> Made {
    let made = id.map_or(Value::Null, |id| {
        let mut made = serde_json::Map::new();
        made.insert(key.to_owned(), Value::from(id));
        Value::Object(made)
    });
    Made::Done {
        link: posted["html_url"].as_str().map(str::to_owned),
        made,
    }
}

/// How an undo that `result` says ended.
fn undone(result: Result<Value, String>) -> Made {
    match result {
        Ok(_) => Made::done(None),
        Err(why) => Made::Failed(why),
    }
}

/// The web page of work item `id` in `azure`'s project.
fn work_item_url(azure: &AzureRepo, id: u64) -> String {
    format!(
        "{}/{}/_workitems/edit/{id}",
        azure.organization_url(),
        percent_encode(&azure.project)
    )
}

/// `text` as HTML, as Azure Boards keeps a comment and a description: its lines, escaped.
fn html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    escaped.lines().collect::<Vec<_>>().join("<br>")
}

/// Whether `commit` is a commit's ID, as its host gives it.
fn commit_ok(commit: &str) -> bool {
    (4..=64).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit())
}

/// The first 12 characters of a commit's ID.
fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

/// The most threads one review posts.
pub(in crate::inbox::actions) const MAX_THREADS: usize = 20;
/// The most characters of a thread's text.
pub(in crate::inbox::actions) const MAX_THREAD_CHARS: usize = 2000;
/// Azure DevOps' type of branch policy that requires a status check.
const STATUS_POLICY: &str = "cbdc66da-9728-4af8-aada-9a5a32e4a226";
/// Azure DevOps' type of branch policy that requires a minimum number of reviewers.
const REVIEWERS_POLICY: &str = "fa4e907d-c16b-4a4c-9dfa-4906e5d171dd";

/// A review's thread on a line a pull request changes: its file, relative to the repository's
/// root, and its line in the new version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::inbox::actions) struct Thread {
    pub path: String,
    pub line: u64,
    pub text: String,
}

impl Thread {
    /// As a change keeps it: `{"path", "line", "text"}`.
    pub(in crate::inbox::actions) fn json(&self) -> Value {
        json!({ "path": self.path, "line": self.line, "text": self.text })
    }
}

/// Where one of a review's own threads is on its host (#2189): on GitHub, its first comment's
/// ID, which a reply answers, and its node ID, which resolving it names; on Azure Repos, its ID.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadAt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<u64>,
}

/// One of a review's own threads that a later review answers or resolves (#2189): where its
/// host has it, its file and line, and what it says there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    #[serde(flatten)]
    pub at: ThreadAt,
    pub path: String,
    pub line: u64,
    pub text: String,
}

impl Answer {
    /// As a change keeps it: `{"comment", "node"}` or `{"thread"}`, with `"path"`, `"line"`
    /// and `"text"`.
    pub(in crate::inbox::actions) fn json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// Whether `node` is a node ID as GitHub gives one.
fn node_ok(node: &str) -> bool {
    (1..=200).contains(&node.len())
        && node
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '='))
}

/// The answers or resolutions at `key` where a change acts (`at["answer"]`,
/// `at["resolve"]`): those whose thread its host can find, on a file and a line, at most
/// [`MAX_THREADS`], each text cut to [`MAX_THREAD_CHARS`].
pub(in crate::inbox::actions) fn answers_of(at: &Value, key: &str) -> Vec<Answer> {
    let listed = at.get(key).and_then(Value::as_array);
    listed
        .into_iter()
        .flatten()
        .filter_map(|answer| serde_json::from_value::<Answer>(answer.clone()).ok())
        .filter(|answer| {
            let at = &answer.at;
            let github = at.comment.is_some() && at.node.as_deref().is_some_and(node_ok);
            (github || at.thread.is_some())
                && thread_path_ok(&answer.path)
                && answer.line > 0
                && !answer.text.trim().is_empty()
        })
        .map(|answer| Answer {
            text: crate::inbox::cut(answer.text.trim(), MAX_THREAD_CHARS),
            ..answer
        })
        .take(MAX_THREADS)
        .collect()
}

/// Whether `path` names a file in a repository as a review's thread is on it: relative, of
/// parts that aren't empty nor `..`, without backslashes or control characters.
pub(in crate::inbox::actions) fn thread_path_ok(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1000
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|part| part.is_empty() || part == "..")
}

/// The threads where a change acts (`at["threads"]`), those that are each on a file and a line
/// and say something, at most [`MAX_THREADS`], each text cut to [`MAX_THREAD_CHARS`].
fn threads_of(at: &Value) -> Vec<Thread> {
    let listed = at.get("threads").and_then(Value::as_array);
    listed
        .into_iter()
        .flatten()
        .filter_map(|thread| {
            let path = thread["path"]
                .as_str()
                .filter(|path| thread_path_ok(path))?;
            let line = thread["line"].as_u64().filter(|line| *line > 0)?;
            let text = thread["text"]
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())?;
            Some(Thread {
                path: path.to_owned(),
                line,
                text: crate::inbox::cut(text, MAX_THREAD_CHARS),
            })
        })
        .take(MAX_THREADS)
        .collect()
}

/// The comments a change made on Azure Repos, each its thread's and its own ID: its `thread`
/// and `comment`, or each of its `threads`'.
fn comments_of(made: &Value) -> Vec<(u64, u64)> {
    let one = |made: &Value| Some((made_u64(made, "thread")?, made_u64(made, "comment")?));
    match made.get("threads").and_then(Value::as_array) {
        Some(threads) => threads.iter().filter_map(one).collect(),
        None => one(made).into_iter().collect(),
    }
}

/// Whether a branch policy's configuration on Azure Repos is a check: a build validation, or
/// a status check.
fn is_check_policy(config: &Value) -> bool {
    crate::azure_repos::is_build_policy(config)
        || config["type"]["id"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case(STATUS_POLICY))
        || config["type"]["displayName"].as_str() == Some("Status")
}

/// Whether a branch policy's configuration on Azure Repos requires a minimum number of
/// reviewers.
fn is_reviewers_policy(config: &Value) -> bool {
    config["type"]["id"]
        .as_str()
        .is_some_and(|id| id.eq_ignore_ascii_case(REVIEWERS_POLICY))
        || config["type"]["displayName"].as_str() == Some("Minimum number of reviewers")
}

/// How a check stands on a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    Passed,
    Pending,
    Failed,
    /// A required check that hasn't reported on it yet.
    Missing,
}

/// How a pull request's required checks stand on its head (see
/// [`Repository::required_checks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::inbox::actions) enum Checks {
    /// They passed, as it says.
    Passed(String),
    /// Some run, or haven't reported yet, as it says.
    Pending(String),
    /// Some failed, as it says.
    Failed(String),
}

impl Checks {
    /// How the checks of `states`, each by its name, stand: those `required` names (a check
    /// it doesn't have hasn't reported yet), or when it names none, all of them.
    fn of(states: &[(String, Check)], required: Option<&[String]>) -> Self {
        let required = required.filter(|required| !required.is_empty());
        let counted: Vec<(String, Check)> = match required {
            Some(required) => required
                .iter()
                .map(|name| {
                    let found = states.iter().find(|(named, _)| named == name);
                    (
                        name.clone(),
                        found.map_or(Check::Missing, |(_, state)| *state),
                    )
                })
                .collect(),
            None => states.to_vec(),
        };
        let named = |wanted: Check| -> Vec<&str> {
            let found = counted.iter().filter(|(_, state)| *state == wanted);
            found.map(|(name, _)| name.as_str()).collect()
        };
        let failed = named(Check::Failed);
        if !failed.is_empty() {
            return Self::Failed(format!("{} failed", listed(&failed)));
        }
        let (running, missing) = (named(Check::Pending), named(Check::Missing));
        if !running.is_empty() || !missing.is_empty() {
            let mut said = Vec::new();
            if !running.is_empty() {
                let verb = if running.len() == 1 { "is" } else { "are" };
                said.push(format!("{} {verb} still running", listed(&running)));
            }
            if !missing.is_empty() {
                let verb = if missing.len() == 1 {
                    "hasn't"
                } else {
                    "haven't"
                };
                said.push(format!("{} {verb} reported yet", listed(&missing)));
            }
            return Self::Pending(said.join(", and "));
        }
        let passed = named(Check::Passed);
        Self::Passed(match (required, passed.is_empty()) {
            (Some(_), _) => format!("its required checks passed: {}", listed(&passed)),
            (None, true) => "none is required, and none reported on it".to_owned(),
            (None, false) => format!(
                "none is required, and its checks passed: {}",
                listed(&passed)
            ),
        })
    }
}

/// `names` in words: "build", "build and test", "build, lint and test".
fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("`{one}`"),
        [rest @ .., last] => {
            let rest: Vec<String> = rest.iter().map(|name| format!("`{name}`")).collect();
            format!("{} and `{last}`", rest.join(", "))
        }
    }
}
