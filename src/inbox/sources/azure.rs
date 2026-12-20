//! The Inbox's Azure Boards source, optional, for the repositories on for the Inbox that an
//! Azure DevOps account reaches (see [`crate::repo_account`]): with each one's account, through
//! the Azure CLI,
//!
//! - the work items assigned to the owner that changed since the last look, in each project
//!   those repositories' work items are in (see [`crate::inbox::WorkItems`]), within their area
//!   paths when they set some: one WIQL query (`az boards query`) for each project;
//! - the active pull requests of each Azure Repos repository with the owner as a reviewer
//!   (`az repos pr list --reviewer me`), each one once.
//!
//! A change the account made itself isn't one. Each item keeps its repository's account to act
//! with later (see [`crate::inbox::Arrived::account`]), and each call is in the agent's audit
//! log (see [`crate::audit::InboxCallRecord`]). The query goes to az in a file, never on its
//! command line. The first look starts from then.
//!
//! A pull request newly listed asks the owner directly, as a review request, and so does a
//! work item assigned to them since the last look's newest change (see [`Ask`]): a second
//! query, only when work items changed, asks which of them were assigned then (WIQL's `ASOF`,
//! see [`assigned_at`]); of those that were, the history of each, up to [`MAX_HISTORIES`] of
//! them (`az devops invoke`, Azure Boards' updates), says whether its assignee changed since,
//! so one reassigned to them and back between looks asks too (see [`reassigned_since`]). Other
//! changes to work items assigned to them are chatter.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Look, Meter, OnRepo, Stop, Tools, millis, secs, text_of};
use crate::audit::InboxCallOutcome;
use crate::azure_repos::{AzFiles, az_json};
use crate::inbox::{Arrived, Ask, Ref, Sender, Source, WorkItems};
use crate::repo_account::{AzureRepo, Connected, RepoAccount, RepoHost, RepoRef, percent_encode};

/// The most projects one look queries.
pub const MAX_PROJECTS: usize = 10;
/// The most repositories whose pull requests one look lists.
pub const MAX_REPOS: usize = 20;
/// The most work items of a project whose history one look reads.
pub const MAX_HISTORIES: usize = 20;
/// The most updates of a work item's history read, its newest.
const MAX_UPDATES: u64 = 200;
/// What the audit log says the source called.
const QUERY: &str = "az boards query";
const UPDATES: &str = "az devops invoke";
const PULL_REQUESTS: &str = "az repos pr list";

/// What the Azure Boards source keeps between looks: times and IDs, never a work item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checkpoint {
    /// The newest change read in each project (`<organization>/<project>`, in lower case), in
    /// milliseconds since the Unix epoch.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub work_items: BTreeMap<String, i64>,
    /// The active pull requests with the owner as a reviewer already read, by repository.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub pull_requests: BTreeMap<String, Vec<u64>>,
}

/// A project whose work items are queried, with the account of the first repository whose
/// work items are there.
struct Project<'a> {
    organization: String,
    project: String,
    /// Its area paths that the repositories set; none: the whole project.
    areas: Option<Vec<String>>,
    repo: &'a RepoRef,
    account: &'a RepoAccount,
}

impl Project<'_> {
    fn key(&self) -> String {
        format!("{}/{}", self.organization, self.project).to_ascii_lowercase()
    }
}

/// The projects of the work items of `repos` that an Azure DevOps account reaches, each once.
fn projects(repos: &[OnRepo]) -> Vec<Project<'_>> {
    let mut projects: Vec<Project> = Vec::new();
    for (settings, account) in repos {
        if account.host() != RepoHost::AzureRepos {
            continue;
        }
        let Ok(WorkItems::AzureBoards {
            organization,
            project,
            area_paths,
        }) = settings.work_items()
        else {
            continue;
        };
        let areas = (!area_paths.is_empty()).then_some(area_paths);
        let same = projects.iter_mut().find(|known| {
            known.organization.eq_ignore_ascii_case(&organization)
                && known.project.eq_ignore_ascii_case(&project)
        });
        match same {
            Some(known) => match (&mut known.areas, areas) {
                (Some(known), Some(areas)) => known.extend(areas),
                (known, _) => *known = None,
            },
            None => projects.push(Project {
                organization,
                project,
                areas,
                repo: &settings.repo,
                account,
            }),
        }
    }
    projects
}

/// `text` as a WIQL string, its quotes doubled.
pub(crate) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The WIQL query of the work items assigned to the account in `project` that changed on or
/// after the day of `since` (milliseconds since the Unix epoch), newest first.
pub fn wiql(project: &str, areas: Option<&[String]>, since: i64) -> String {
    let day = chrono::DateTime::from_timestamp_millis(since)
        .unwrap_or_default()
        .format("%Y-%m-%d");
    let mut query = format!(
        "SELECT [System.Id], [System.Title], [System.WorkItemType], [System.ChangedDate], \
         [System.ChangedBy] FROM WorkItems WHERE [System.TeamProject] = {} AND \
         [System.AssignedTo] = @Me AND [System.ChangedDate] >= '{day}'",
        quoted(project)
    );
    if let Some(areas) = areas {
        let under: Vec<String> = areas
            .iter()
            .map(|area| format!("[System.AreaPath] UNDER {}", quoted(area)))
            .collect();
        query.push_str(&format!(" AND ({})", under.join(" OR ")));
    }
    query.push_str(" ORDER BY [System.ChangedDate] DESC");
    query
}

/// Reads the work items and pull requests of the Azure DevOps repositories on for the Inbox
/// (`repos`) since `old` at `now` (milliseconds since the Unix epoch), with `tools`, each call
/// taken from `meter`. A project or repository that fails keeps its checkpoint and doesn't
/// stop the others; the look fails when all of them do.
pub async fn look(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    old: &Checkpoint,
    repos: &[OnRepo],
    now: i64,
) -> Result<Look<Checkpoint>, Stop> {
    let mut look: Look<Checkpoint> = Look::default();
    let mut tried = 0;
    let mut failed = Vec::new();
    for project in projects(repos).iter().take(MAX_PROJECTS) {
        let key = project.key();
        let since = old.work_items.get(&key).copied().unwrap_or(now);
        tried += 1;
        match work_items(tools, meter, project, since).await {
            Ok((items, newest)) => {
                look.items.extend(items);
                look.next.work_items.insert(key, newest);
            }
            Err(Stop::Failed { why, .. }) => {
                failed.push(format!("{}: {why}", project.key()));
                look.next.work_items.insert(key, since);
            }
            Err(budget) => return Err(budget),
        }
    }
    let on_azure = repos
        .iter()
        .filter(|(settings, account)| {
            settings.repo.host_kind() == RepoHost::AzureRepos
                && account.host() == RepoHost::AzureRepos
        })
        .take(MAX_REPOS);
    for (settings, account) in on_azure {
        let key = settings.repo.to_string();
        let seen = old.pull_requests.get(&key).cloned().unwrap_or_default();
        tried += 1;
        match pull_requests(tools, meter, &settings.repo, account, &seen, now).await {
            Ok((items, listed)) => {
                look.items.extend(items);
                look.next.pull_requests.insert(key, listed);
            }
            Err(Stop::Failed { why, .. }) => {
                failed.push(format!("{key}: {why}"));
                look.next.pull_requests.insert(key, seen);
            }
            Err(budget) => return Err(budget),
        }
    }
    if !failed.is_empty() && failed.len() == tried {
        return Err(Stop::failed(failed.join("; ")));
    }
    look.problems = failed;
    Ok(look)
}

/// The account of `repo` and its token, as Proofkin calls az with them.
async fn token(tools: &Tools<'_>, repo: &RepoRef, account: &RepoAccount) -> Result<String, Stop> {
    crate::repo_account::token(repo, account, tools.store, tools.az)
        .await
        .map_err(|e| Stop::failed(format!("{e:#}")))
}

/// The work items assigned to the owner in `project` that changed after `since`
/// (milliseconds since the Unix epoch), and the newest change read. One assigned to them since
/// `since` asks them directly (see [`assigned_at`] and [`reassigned_since`]).
async fn work_items(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    project: &Project<'_>,
    since: i64,
) -> Result<(Vec<Arrived>, i64), Stop> {
    let token = token(tools, project.repo, project.account).await?;
    let azure = AzureRepo {
        organization: project.organization.clone(),
        project: project.project.clone(),
        repository: project.project.clone(),
    };
    let target = format!("{}/{}", project.organization, project.project);
    let query = wiql(&project.project, project.areas.as_deref(), since);
    let answer = boards_query(tools, meter, project, &token, &query).await?;
    let me = match project.account {
        RepoAccount::AzLogin { user } => Some(user.as_str()),
        _ => None,
    };
    let mut items = Vec::new();
    let mut ids = Vec::new();
    let mut revs = Vec::new();
    let mut newest = since;
    for item in answer.as_array().into_iter().flatten() {
        let fields = item.get("fields").unwrap_or(&Value::Null);
        let Some(id) = work_item_id(item) else {
            continue;
        };
        let Some(changed) = millis(fields.get("System.ChangedDate")) else {
            continue;
        };
        if changed <= since {
            continue;
        }
        newest = newest.max(changed);
        let (by, by_id) = person(fields.get("System.ChangedBy"));
        if me.is_some_and(|me| by_id.eq_ignore_ascii_case(me)) {
            continue;
        }
        let rev = item.get("rev").and_then(Value::as_u64).unwrap_or(0);
        let title = text_of(fields, "System.Title");
        let kind = Some(text_of(fields, "System.WorkItemType"))
            .filter(|kind| !kind.is_empty())
            .unwrap_or("Work item");
        ids.push(id);
        revs.push(rev);
        items.push(Arrived {
            id: format!("{}/{id}@{rev}", project.organization.to_ascii_lowercase()),
            at: secs(changed),
            sender: Sender {
                id: by_id,
                name: by,
            },
            place: target.clone(),
            place_name: None,
            link: Some(format!(
                "{}/{}/_workitems/edit/{id}",
                azure.organization_url(),
                percent_encode(&project.project)
            )),
            subject: title.to_owned(),
            text: format!("{kind} {id}, assigned to you, changed: {title}"),
            refs: vec![Ref::WorkItem {
                organization: Some(project.organization.to_ascii_lowercase()),
                id,
            }],
            account: Some(Connected {
                repo: project.repo.clone(),
                account: project.account.clone(),
            }),
            cc_only: false,
            answered: false,
            ask: None,
            standing_ask: None,
            conversation: None,
        });
    }
    let described = project.account.describe(project.repo);
    tools.record(
        Source::AzureBoards,
        QUERY,
        &target,
        &described,
        InboxCallOutcome::Ok,
        items.len(),
    );
    if !ids.is_empty() {
        let mut unique = ids.clone();
        unique.sort_unstable();
        unique.dedup();
        let query = assigned_at(&project.project, &unique, since);
        let answer = boards_query(tools, meter, project, &token, &query).await?;
        let before: Vec<u64> = answer
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(work_item_id)
            .collect();
        let mut assigned = 0;
        for (item, id) in items.iter_mut().zip(&ids) {
            if !before.contains(id) {
                item.ask = Some(Ask::Assignment);
                assigned += 1;
            }
        }
        tools.record(
            Source::AzureBoards,
            QUERY,
            &target,
            &described,
            InboxCallOutcome::Ok,
            assigned,
        );
        // Assigned to them then and now: reassigned to them since if its assignee changed
        // since, as its history says.
        let mut read = 0;
        for ((item, id), rev) in items.iter_mut().zip(&ids).zip(&revs) {
            if item.ask.is_some() || read == MAX_HISTORIES {
                continue;
            }
            read += 1;
            let updates = updates(tools, meter, project, &token, *id, *rev).await?;
            let back = reassigned_since(&updates, since, me);
            if back {
                item.ask = Some(Ask::Assignment);
            }
            tools.record(
                Source::AzureBoards,
                UPDATES,
                &target,
                &described,
                InboxCallOutcome::Ok,
                usize::from(back),
            );
        }
    }
    Ok((items, newest))
}

/// Whether work item history `updates` (Azure Boards' updates, oldest first) changed its
/// assignee after `since` (milliseconds since the Unix epoch), its last such change not made
/// by `me`.
pub fn reassigned_since(updates: &Value, since: i64, me: Option<&str>) -> bool {
    let last = updates["value"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find(|update| {
            update.pointer("/fields/System.AssignedTo").is_some()
                && millis(update.pointer("/fields/System.ChangedDate/newValue"))
                    .is_some_and(|at| at > since)
        });
    last.is_some_and(|update| {
        let (_, by) = person(update.get("revisedBy"));
        !me.is_some_and(|me| by.eq_ignore_ascii_case(me))
    })
}

/// The newest [`MAX_UPDATES`] updates of work item `id` of `project`, at revision `rev`, with
/// `token`, taken from `meter` (Azure Boards' updates API, through `az devops invoke`). A
/// failed call is in the audit log.
async fn updates(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    project: &Project<'_>,
    token: &str,
    id: u64,
    rev: u64,
) -> Result<Value, Stop> {
    let azure = AzureRepo {
        organization: project.organization.clone(),
        project: project.project.clone(),
        repository: project.project.clone(),
    };
    let skip = rev.saturating_sub(MAX_UPDATES);
    let args = [
        "devops".to_owned(),
        "invoke".to_owned(),
        "--area".to_owned(),
        "wit".to_owned(),
        "--resource".to_owned(),
        "updates".to_owned(),
        "--api-version".to_owned(),
        "7.1-preview".to_owned(),
        "--http-method".to_owned(),
        "GET".to_owned(),
        "--output".to_owned(),
        "json".to_owned(),
        format!("--organization={}", azure.organization_url()),
        "--route-parameters".to_owned(),
        format!("project={}", project.project),
        format!("id={id}"),
        "--query-parameters".to_owned(),
        format!("$top={MAX_UPDATES}"),
        format!("$skip={skip}"),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    meter.take()?;
    match az_json(tools.az, project.account, token, &args).await {
        Ok(answer) => Ok(answer),
        Err(e) => {
            tools.record(
                Source::AzureBoards,
                UPDATES,
                &format!("{}/{}", project.organization, project.project),
                &project.account.describe(project.repo),
                InboxCallOutcome::Failed,
                0,
            );
            Err(Stop::failed(format!("{e:#}")))
        }
    }
}

/// A work item's ID, as `az boards query` lists it.
fn work_item_id(item: &Value) -> Option<u64> {
    item.get("id")
        .or_else(|| item.pointer("/fields/System.Id"))
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
}

/// The WIQL query of which of the work items `ids` of `project` were assigned to the account
/// at `since` (milliseconds since the Unix epoch): those that weren't were assigned to them
/// since (#2669).
pub fn assigned_at(project: &str, ids: &[u64], since: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(since)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
    format!(
        "SELECT [System.Id] FROM WorkItems WHERE [System.TeamProject] = {} AND [System.Id] IN \
         ({}) AND [System.AssignedTo] = @Me ASOF '{at}'",
        quoted(project),
        ids.join(", ")
    )
}

/// Runs the WIQL `query` in `project` with `token`, taken from `meter`: az reads it from a
/// file. A failed call is in the audit log.
async fn boards_query(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    project: &Project<'_>,
    token: &str,
    query: &str,
) -> Result<Value, Stop> {
    let files = AzFiles::new().map_err(|e| Stop::failed(format!("{e:#}")))?;
    let path = files
        .write("query.wiql", query)
        .map_err(|e| Stop::failed(format!("{e:#}")))?;
    let azure = AzureRepo {
        organization: project.organization.clone(),
        project: project.project.clone(),
        repository: project.project.clone(),
    };
    let args = [
        "boards".to_owned(),
        "query".to_owned(),
        format!("--wiql=@{}", path.display()),
        format!("--organization={}", azure.organization_url()),
        format!("--project={}", project.project),
        "--output".to_owned(),
        "json".to_owned(),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    meter.take()?;
    match az_json(tools.az, project.account, token, &args).await {
        Ok(answer) => Ok(answer),
        Err(e) => {
            tools.record(
                Source::AzureBoards,
                QUERY,
                &format!("{}/{}", project.organization, project.project),
                &project.account.describe(project.repo),
                InboxCallOutcome::Failed,
                0,
            );
            Err(Stop::failed(format!("{e:#}")))
        }
    }
}

/// A person as Azure DevOps gives one: their name and unique name, from an identity or from
/// `Name <name@example.com>`.
pub(crate) fn person(value: Option<&Value>) -> (String, String) {
    match value {
        Some(Value::Object(_)) => {
            let value = value.unwrap_or(&Value::Null);
            (
                text_of(value, "displayName").to_owned(),
                text_of(value, "uniqueName").to_owned(),
            )
        }
        Some(Value::String(text)) => match text.trim().rsplit_once('<') {
            Some((name, rest)) => (
                name.trim().to_owned(),
                rest.trim_end_matches('>').trim().to_owned(),
            ),
            None => (text.trim().to_owned(), text.trim().to_owned()),
        },
        _ => (String::new(), String::new()),
    }
}

/// The active pull requests of `repo` with the owner as a reviewer that `seen` doesn't have,
/// read with `account` at `now` (milliseconds since the Unix epoch), and those listed now.
async fn pull_requests(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    repo: &RepoRef,
    account: &RepoAccount,
    seen: &[u64],
    now: i64,
) -> Result<(Vec<Arrived>, Vec<u64>), Stop> {
    let azure =
        AzureRepo::of_linked(&repo.host, &repo.slug).map_err(|e| Stop::failed(format!("{e:#}")))?;
    let token = token(tools, repo, account).await?;
    let args = [
        "repos".to_owned(),
        "pr".to_owned(),
        "list".to_owned(),
        format!("--organization={}", azure.organization_url()),
        format!("--project={}", azure.project),
        format!("--repository={}", azure.repository),
        "--reviewer".to_owned(),
        "me".to_owned(),
        "--status".to_owned(),
        "active".to_owned(),
        "--output".to_owned(),
        "json".to_owned(),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    meter.take()?;
    let target = repo.to_string();
    let described = account.describe(repo);
    let answer = match az_json(tools.az, account, &token, &args).await {
        Ok(answer) => answer,
        Err(e) => {
            tools.record(
                Source::AzureBoards,
                PULL_REQUESTS,
                &target,
                &described,
                InboxCallOutcome::Failed,
                0,
            );
            return Err(Stop::failed(format!("{e:#}")));
        }
    };
    let mut items = Vec::new();
    let mut listed = Vec::new();
    for pr in answer.as_array().into_iter().flatten() {
        let Some(number) = pr
            .get("pullRequestId")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
        else {
            continue;
        };
        listed.push(number);
        if seen.contains(&number) {
            continue;
        }
        let (by, by_id) = person(pr.get("createdBy"));
        let at = millis(pr.get("creationDate")).unwrap_or(now);
        let title = text_of(pr, "title");
        items.push(Arrived {
            id: format!("{target}/pullrequest/{number}"),
            at: secs(at),
            sender: Sender {
                id: by_id,
                name: by,
            },
            place: target.clone(),
            place_name: None,
            link: Some(azure.pull_request_url(number)),
            subject: title.to_owned(),
            text: format!(
                "You are a reviewer of the pull request {title:?}: {}",
                text_of(pr, "description")
            ),
            refs: vec![Ref::PullRequest {
                repo: azure.repo_ref().to_string(),
                number,
            }],
            account: Some(Connected {
                repo: repo.clone(),
                account: account.clone(),
            }),
            cc_only: false,
            answered: false,
            ask: Some(Ask::ReviewRequest),
            standing_ask: None,
            conversation: None,
        });
    }
    tools.record(
        Source::AzureBoards,
        PULL_REQUESTS,
        &target,
        &described,
        InboxCallOutcome::Ok,
        items.len(),
    );
    listed.sort_unstable();
    Ok((items, listed))
}
