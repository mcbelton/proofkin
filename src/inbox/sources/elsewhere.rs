//! Done elsewhere (#2892): at the GitHub and Azure Boards sources' looks, the Inbox reads what
//! each request waiting for the owner, or new, is about, and moves the request out of the way
//! when it was done elsewhere (see [`crate::inbox::Requests::done_elsewhere`]):
//!
//! - a GitHub pull request that merged or closed, or that no longer requests the owner's review
//!   nor a team of theirs, when a notification asked them for one; a GitHub issue that closed,
//!   or is no longer assigned to them, when one assigned it to them: one GraphQL query for each
//!   repository, with its account (`gh api graphql`), for up to [`MAX_PER_QUERY`] requests;
//! - an Azure Boards work item that closed, or is no longer assigned to the owner (known only
//!   for an az login account): one WIQL query (`az boards query`) for each project, with the
//!   account of the first repository whose work items are there.
//!
//! The reads only read. A request is read at most once every [`READ_EVERY_SECS`], counted
//! from its last read and from when its newest item came, kept in the request (see
//! [`crate::inbox::Watch::read`]); one a query answered without it, such as a pull request
//! GitHub can't find, waits the hour too. A failed read changes nothing, isn't counted as one,
//! and its query waits [`BACKOFF_SECS`] before it is tried again. Each query is taken from its
//! source's daily share of calls (see [`super::Meter`]), and is in the agent's audit log (see
//! [`crate::audit::InboxCallRecord`]), never what it read.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use super::{Meter, OnRepo, Stop, Tools, millis, secs, text_of};
use crate::audit::InboxCallOutcome;
use crate::azure_repos::{AzFiles, az_json};
use crate::inbox::{Ask, Fact, Reason, Ref, Request, Requests, Source, State, WorkItems};
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoAccount, RepoHost, RepoRef};

/// The least time between two reads of a request, and between when its newest item came and
/// its first read: an hour.
pub const READ_EVERY_SECS: u64 = 60 * 60;
/// The most requests one query reads.
pub const MAX_PER_QUERY: usize = 50;
/// How long a query that failed waits before it is tried again: ten minutes.
pub const BACKOFF_SECS: u64 = 10 * 60;
/// What the audit log says the reads called.
const GRAPHQL: &str = "gh api graphql";
const QUERY: &str = "az boards query";
/// How long a call may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// The most review requests, assignees and team members a query reads of each.
const MAX_LISTED: usize = 20;
const MAX_MEMBERS: usize = 100;
/// The work item states that are done, whichever process the project uses.
const DONE_STATES: [&str; 5] = ["Closed", "Done", "Removed", "Completed", "Cut"];

/// A request to read: its ID, the number of what it is about, and what it asked the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    request: String,
    number: u64,
    what: String,
    /// It asked the owner's review.
    review: bool,
    /// It assigned them something.
    assigned: bool,
}

/// Where a query reads.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// A GitHub repository.
    Github,
    /// An Azure Boards project, with the owner's unique name when the account says it.
    Boards {
        organization: String,
        project: String,
        me: Option<String>,
    },
}

/// One query: the requests it reads, where, with the account of `repo`.
struct Batch<'a> {
    key: String,
    repo: &'a RepoRef,
    account: &'a RepoAccount,
    place: Place,
    wanted: Vec<Wanted>,
}

/// Whether `request` is due a read at `now`: it waits for the owner or is new, and neither
/// its last read nor its newest item is within [`READ_EVERY_SECS`].
fn due(request: &Request, now: u64) -> bool {
    let since = request.elsewhere.read.unwrap_or(0).max(request.last_seen());
    matches!(request.state, State::Waiting | State::New)
        && now >= since.saturating_add(READ_EVERY_SECS)
}

/// What `request` asked the owner about `about`, as items of `source`: a review, an
/// assignment.
fn asks(request: &Request, source: Source, about: &Ref) -> (bool, bool) {
    let mut review = false;
    let mut assigned = false;
    let about_it = request
        .items
        .iter()
        .filter(|item| item.source == source && item.refs.iter().any(|r| r.same(about)));
    for item in about_it {
        review |= item.ask == Some(Ask::ReviewRequest);
        assigned |= item.ask == Some(Ask::Assignment);
    }
    (review, assigned)
}

/// The GitHub pull request or issue `request`'s newest GitHub notification is about, in the
/// repository on for the Inbox that read it, with that repository's account now.
fn on_github<'a>(request: &Request, on: &'a [OnRepo]) -> Option<(&'a OnRepo, Wanted)> {
    for item in request.items.iter().rev() {
        let Some(connected) = item
            .account
            .as_ref()
            .filter(|_| item.source == Source::Github)
        else {
            continue;
        };
        let repo = connected.repo.to_string();
        let found = item.refs.iter().find_map(|r| match r {
            Ref::PullRequest { repo: of, number } | Ref::Issue { repo: of, number }
                if of.eq_ignore_ascii_case(&repo) =>
            {
                Some((r, *number))
            }
            _ => None,
        });
        let Some((about, number)) = found else {
            continue;
        };
        let repo_on = on.iter().find(|(settings, account)| {
            settings.repo.to_string().eq_ignore_ascii_case(&repo)
                && settings.repo.host_kind() == RepoHost::Github
                && account.host() == RepoHost::Github
        })?;
        let (review, assigned) = asks(request, Source::Github, about);
        let wanted = Wanted {
            request: request.id.clone(),
            number,
            what: format!("{repo}#{number}"),
            review,
            assigned,
        };
        return Some((repo_on, wanted));
    }
    None
}

/// The Azure Boards work item `request`'s newest work item item is about, with its
/// organization and project, and the repository on for the Inbox whose work items are there.
fn on_boards<'a>(
    request: &Request,
    on: &'a [OnRepo],
) -> Option<(&'a OnRepo, String, String, Wanted)> {
    for item in request.items.iter().rev() {
        if item.source != Source::AzureBoards {
            continue;
        }
        let found = item.refs.iter().find_map(|r| match r {
            Ref::WorkItem {
                organization: Some(organization),
                id,
            } => Some((organization, *id)),
            _ => None,
        });
        let (Some((organization, id)), Some((_, project))) = (found, item.place.split_once('/'))
        else {
            continue;
        };
        let repo_on = on.iter().find(|(settings, account)| {
            account.host() == RepoHost::AzureRepos
                && matches!(
                    settings.work_items(),
                    Ok(WorkItems::AzureBoards { organization: o, project: p, .. })
                        if o.eq_ignore_ascii_case(organization) && p.eq_ignore_ascii_case(project)
                )
        })?;
        let Ok(WorkItems::AzureBoards {
            organization,
            project,
            ..
        }) = repo_on.0.work_items()
        else {
            continue;
        };
        let wanted = Wanted {
            request: request.id.clone(),
            number: id,
            what: format!("{organization}/{project}#{id}"),
            review: false,
            assigned: true,
        };
        return Some((repo_on, organization, project, wanted));
    }
    None
}

/// The queries of `source` that read the requests of `requests` due at `now`, of the
/// repositories on for the Inbox `on`: one for each repository or project, of up to
/// [`MAX_PER_QUERY`] requests.
fn batches<'a>(requests: &Requests, on: &'a [OnRepo], source: Source, now: u64) -> Vec<Batch<'a>> {
    let mut batches: Vec<Batch> = Vec::new();
    for request in requests.requests.iter().filter(|r| due(r, now)) {
        let found = match source {
            Source::Github => on_github(request, on).map(|(repo_on, wanted)| {
                let key = repo_on.0.repo.to_string().to_ascii_lowercase();
                (repo_on, key, Place::Github, wanted)
            }),
            Source::AzureBoards => {
                on_boards(request, on).map(|(repo_on, organization, project, wanted)| {
                    let key = format!("{organization}/{project}").to_ascii_lowercase();
                    let me = match &repo_on.1 {
                        RepoAccount::AzLogin { user } => Some(user.clone()),
                        _ => None,
                    };
                    let place = Place::Boards {
                        organization,
                        project,
                        me,
                    };
                    (repo_on, key, place, wanted)
                })
            }
            Source::Teams | Source::Mail => None,
        };
        let Some(((settings, account), key, place, wanted)) = found else {
            continue;
        };
        match batches.iter_mut().find(|batch| batch.key == key) {
            Some(batch) if batch.wanted.len() < MAX_PER_QUERY => batch.wanted.push(wanted),
            Some(_) => {}
            None => batches.push(Batch {
                key,
                repo: &settings.repo,
                account,
                place,
                wanted: vec![wanted],
            }),
        }
    }
    batches
}

/// Reads, with `tools` and each query taken from `meter`, what the requests of `profile`'s
/// Inbox due at `now` (seconds since the Unix epoch) are about, in `source` (GitHub or Azure
/// Boards), of the repositories on for the Inbox `on`, and moves those done elsewhere. A query
/// waiting in `backoff` (by its repository or project, until when) after it failed isn't made;
/// one that fails waits there. Returns how many requests moved.
pub async fn look(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    profile: &Profile,
    backoff: &mut HashMap<String, u64>,
    source: Source,
    on: &[OnRepo],
    now: u64,
) -> Result<usize> {
    let requests = Requests::load(profile)?;
    let mut facts = Vec::new();
    let mut unanswered = Vec::new();
    for batch in batches(&requests, on, source, now) {
        if backoff.get(&batch.key).is_some_and(|until| now < *until) {
            continue;
        }
        let read = match &batch.place {
            Place::Github => github(tools, meter, &batch).await,
            Place::Boards { .. } => boards(tools, meter, &batch).await,
        };
        match read {
            Ok(read) => {
                backoff.remove(&batch.key);
                unanswered.extend(
                    batch
                        .wanted
                        .into_iter()
                        .filter(|wanted| read.iter().all(|(id, _)| *id != wanted.request))
                        .map(|wanted| wanted.request),
                );
                facts.extend(read);
            }
            Err(Stop::Failed { .. }) => {
                backoff.insert(batch.key, now.saturating_add(BACKOFF_SECS));
            }
            Err(Stop::Budget(_)) => break,
        }
    }
    if facts.is_empty() && unanswered.is_empty() {
        return Ok(0);
    }
    Requests::update(profile, |requests| {
        for id in &unanswered {
            requests.read_nothing(id, now);
        }
        let moved = facts
            .iter()
            .filter(|(id, fact)| requests.done_elsewhere(id, fact, now))
            .count();
        Ok(moved)
    })
}

/// The GraphQL query of the pull requests and issues `numbers` of a repository (variables
/// `owner` and `name`): each by its alias, `n<number>`.
pub fn graphql_query(numbers: &[u64]) -> String {
    let fields = format!(
        "__typename ... on PullRequest {{ state mergedAt closedAt \
         reviewRequests(first: {MAX_LISTED}) {{ totalCount nodes {{ requestedReviewer {{ \
         __typename ... on User {{ isViewer }} ... on Team {{ members(first: {MAX_MEMBERS}) \
         {{ totalCount nodes {{ isViewer }} }} }} }} }} }} \
         assignees(first: {MAX_LISTED}) {{ totalCount nodes {{ isViewer }} }} }} \
         ... on Issue {{ state closedAt assignees(first: {MAX_LISTED}) {{ totalCount nodes {{ \
         isViewer }} }} }}"
    );
    let things: Vec<String> = numbers
        .iter()
        .map(|n| format!("n{n}: issueOrPullRequest(number: {n}) {{ {fields} }}"))
        .collect();
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} \
         }} }}",
        things.join(" ")
    )
}

/// Whether `list` (a connection of nodes with `isViewer`) has the owner: none when it may,
/// past the nodes read.
fn has_viewer(list: &Value) -> Option<bool> {
    let nodes = list["nodes"].as_array()?;
    if nodes.iter().any(|node| node["isViewer"] == json!(true)) {
        return Some(true);
    }
    let total = list["totalCount"].as_u64()?;
    (total <= nodes.len() as u64).then_some(false)
}

/// Whether `pull`'s review requests ask the owner, or a team they are in: none when it can't
/// be told (a reviewer it may not read, or more than were read).
fn review_asked(pull: &Value) -> Option<bool> {
    let requests = &pull["reviewRequests"];
    let mut unknown = false;
    for node in requests["nodes"].as_array()? {
        let reviewer = &node["requestedReviewer"];
        let asked = match reviewer["__typename"].as_str() {
            Some("User") => Some(reviewer["isViewer"] == json!(true)),
            Some("Team") => has_viewer(&reviewer["members"]),
            Some(_) => Some(false),
            None => None,
        };
        match asked {
            Some(true) => return Some(true),
            Some(false) => {}
            None => unknown = true,
        }
    }
    let read = requests["nodes"].as_array().map_or(0, Vec::len) as u64;
    let more = requests["totalCount"].as_u64().is_none_or(|n| n > read);
    (!unknown && !more).then_some(false)
}

/// What a read of `node` (a pull request or an issue, as [`graphql_query`] reads it) found,
/// for `wanted`.
pub(crate) fn github_fact(node: &Value, what: &str, review: bool, assigned: bool) -> Option<Fact> {
    let pull = match node["__typename"].as_str()? {
        "PullRequest" => true,
        "Issue" => false,
        _ => return None,
    };
    let at = |key: &str| millis(node.get(key)).map(secs);
    let ended = match (pull, node["state"].as_str()?) {
        (_, "OPEN") => None,
        (true, "MERGED") => Some((Reason::Merged, at("mergedAt"))),
        (true, "CLOSED") => Some((Reason::Closed, at("closedAt"))),
        (false, "CLOSED") => Some((Reason::IssueClosed, at("closedAt"))),
        _ => return None,
    };
    let review_asked = if pull { review_asked(node) } else { None };
    let assignee = has_viewer(&node["assignees"]);
    Some(fact(
        what,
        ended,
        (review, review_asked),
        (assigned, assignee),
    ))
}

/// The fact of what a request is about that `ended` (or is open), and whose review and
/// assignment, each as `(asked of the owner, still so when known)`, say whether it still asks
/// them.
fn fact(
    what: &str,
    ended: Option<(Reason, Option<u64>)>,
    review: (bool, Option<bool>),
    assigned: (bool, Option<bool>),
) -> Fact {
    let holds = |(asked, now): (bool, Option<bool>)| asked && now != Some(false);
    let still = holds(review) || holds(assigned);
    let dropped = (review.0 || assigned.0) && !still;
    let reason = if review.0 {
        Reason::ReviewNotRequested
    } else {
        Reason::Unassigned
    };
    Fact {
        what: what.to_owned(),
        ended,
        dropped: dropped.then_some(reason),
        asked: (review.0 && review.1 == Some(true)) || (assigned.0 && assigned.1 == Some(true)),
    }
}

/// Reads `batch`'s pull requests and issues in one GraphQL query, taken from `meter`: the
/// facts of those read. One GitHub gave no answer for is unread; a query that failed reads
/// none.
async fn github(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    batch: &Batch<'_>,
) -> Result<Vec<(String, Fact)>, Stop> {
    let target = batch.repo.to_string();
    let described = batch.account.describe(batch.repo);
    let failed = |why: String| {
        tools.record(
            Source::Github,
            GRAPHQL,
            &target,
            &described,
            InboxCallOutcome::Failed,
            0,
        );
        Stop::failed(why)
    };
    let Some((owner, name)) = batch.repo.slug.split_once('/') else {
        return Err(Stop::failed(format!("{target} isn't owner/repository")));
    };
    let token = crate::repo_account::token(batch.repo, batch.account, tools.store, tools.gh)
        .await
        .map_err(|e| Stop::failed(format!("{e:#}")))?;
    let mut numbers: Vec<u64> = batch.wanted.iter().map(|w| w.number).collect();
    numbers.sort_unstable();
    numbers.dedup();
    let body = json!({
        "query": graphql_query(&numbers),
        "variables": { "owner": owner, "name": name },
    });
    let files = AzFiles::new().map_err(|e| Stop::failed(format!("{e:#}")))?;
    let input = files
        .write("query.json", &body.to_string())
        .map_err(|e| Stop::failed(format!("{e:#}")))?
        .display()
        .to_string();
    let host = batch.repo.host.as_str();
    let args = [
        "api",
        "--hostname",
        host,
        "--method",
        "POST",
        "--input",
        input.as_str(),
        "graphql",
    ];
    let mut cmd = tools.gh.command(&args);
    cmd.envs([
        ("GH_TOKEN", token.as_str()),
        ("GH_ENTERPRISE_TOKEN", token.as_str()),
        ("GH_HOST", host),
    ]);
    meter.take()?;
    let out = match tokio::time::timeout(TIMEOUT, tools.gh.run(&mut cmd)).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(failed(format!("{e:#}"))),
        Err(_) => {
            return Err(failed(
                "gh api graphql didn't answer in a minute".to_owned(),
            ));
        }
    };
    // gh exits with an error when GraphQL answers errors too, which it prints with the data.
    let answer: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    let repository = &answer["data"]["repository"];
    if !repository.is_object() {
        let said = String::from_utf8_lossy(&out.stderr);
        let said = crate::redact::redact(said.trim()).0;
        return Err(failed(format!(
            "gh api graphql failed: {}",
            crate::runs::one_line(&said)
        )));
    }
    // A pull request or issue an error names is unread: GitHub may have answered it in part.
    let erred: Vec<&str> = answer["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|error| error["path"].get(1).and_then(Value::as_str))
        .collect();
    let facts: Vec<(String, Fact)> = batch
        .wanted
        .iter()
        .filter_map(|wanted| {
            let alias = format!("n{}", wanted.number);
            if erred.contains(&alias.as_str()) {
                return None;
            }
            let fact = github_fact(
                &repository[&alias],
                &wanted.what,
                wanted.review,
                wanted.assigned,
            )?;
            Some((wanted.request.clone(), fact))
        })
        .collect();
    tools.record(
        Source::Github,
        GRAPHQL,
        &target,
        &described,
        InboxCallOutcome::Ok,
        facts.len(),
    );
    Ok(facts)
}

/// The WIQL query of the state and assignee of the work items `ids` of `project`.
pub fn wiql(project: &str, ids: &[u64]) -> String {
    let ids: Vec<String> = ids.iter().map(u64::to_string).collect();
    format!(
        "SELECT [System.Id], [System.State], [System.AssignedTo], \
         [Microsoft.VSTS.Common.ClosedDate], [Microsoft.VSTS.Common.StateChangeDate] FROM \
         WorkItems WHERE [System.TeamProject] = {} AND [System.Id] IN ({})",
        super::azure::quoted(project),
        ids.join(", ")
    )
}

/// What a read of work item `item` (as [`wiql`]'s query lists it) found, with the owner's
/// unique name `me` if the account says it.
pub(crate) fn work_item_fact(item: &Value, what: &str, me: Option<&str>) -> Fact {
    let fields = item.get("fields").unwrap_or(&Value::Null);
    let state = text_of(fields, "System.State");
    let closed = millis(fields.get("Microsoft.VSTS.Common.ClosedDate")).map(secs);
    let changed = millis(fields.get("Microsoft.VSTS.Common.StateChangeDate")).map(secs);
    let done = closed.is_some() || DONE_STATES.iter().any(|s| s.eq_ignore_ascii_case(state));
    let ended = done.then(|| (Reason::WorkItemClosed, closed.or(changed)));
    let (_, assignee) = super::azure::person(fields.get("System.AssignedTo"));
    let assigned = me.map(|me| assignee.eq_ignore_ascii_case(me));
    fact(what, ended, (false, None), (true, assigned))
}

/// Reads `batch`'s work items in one WIQL query, taken from `meter`: the facts of those read.
/// One Azure Boards didn't list is unread; a query that failed reads none.
async fn boards(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    batch: &Batch<'_>,
) -> Result<Vec<(String, Fact)>, Stop> {
    let Place::Boards {
        organization,
        project,
        me,
    } = &batch.place
    else {
        return Ok(Vec::new());
    };
    let target = format!("{organization}/{project}");
    let described = batch.account.describe(batch.repo);
    let token = crate::repo_account::token(batch.repo, batch.account, tools.store, tools.az)
        .await
        .map_err(|e| Stop::failed(format!("{e:#}")))?;
    let mut ids: Vec<u64> = batch.wanted.iter().map(|w| w.number).collect();
    ids.sort_unstable();
    ids.dedup();
    let files = AzFiles::new().map_err(|e| Stop::failed(format!("{e:#}")))?;
    let path = files
        .write("states.wiql", &wiql(project, &ids))
        .map_err(|e| Stop::failed(format!("{e:#}")))?;
    let azure = AzureRepo {
        organization: organization.clone(),
        project: project.clone(),
        repository: project.clone(),
    };
    let args = [
        "boards".to_owned(),
        "query".to_owned(),
        format!("--wiql=@{}", path.display()),
        format!("--organization={}", azure.organization_url()),
        format!("--project={project}"),
        "--output".to_owned(),
        "json".to_owned(),
    ];
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    meter.take()?;
    let answer = match az_json(tools.az, batch.account, &token, &args).await {
        Ok(answer) => answer,
        Err(e) => {
            tools.record(
                Source::AzureBoards,
                QUERY,
                &target,
                &described,
                InboxCallOutcome::Failed,
                0,
            );
            return Err(Stop::failed(format!("{e:#}")));
        }
    };
    let listed: Vec<&Value> = answer.as_array().into_iter().flatten().collect();
    let facts: Vec<(String, Fact)> = batch
        .wanted
        .iter()
        .filter_map(|wanted| {
            let item = listed.iter().find(|item| {
                let id = item
                    .get("id")
                    .or_else(|| item.pointer("/fields/System.Id"))
                    .and_then(Value::as_u64);
                id == Some(wanted.number)
            })?;
            Some((
                wanted.request.clone(),
                work_item_fact(item, &wanted.what, me.as_deref()),
            ))
        })
        .collect();
    tools.record(
        Source::AzureBoards,
        QUERY,
        &target,
        &described,
        InboxCallOutcome::Ok,
        facts.len(),
    );
    Ok(facts)
}
