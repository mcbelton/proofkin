//! What the lead tools read of GitHub, and the issues, reviews, check re-runs and issue
//! closings they make there ([`LeadGithub`]), through the profile's tracker, linked
//! repositories and account. A pull request's files are read from GitHub's files API, each
//! listed even when its diff is cut (the first page of their list, when it is long), and one
//! at a time, a page at a time, with [`READ_FILE`], which lists them all too and reads their
//! whole diff a page at a time (issue #2406).
//!
//! In a project's session, the issue a tool names is the one the project says (#4430, see
//! [`issue_args`]), read and closed on its own host with the account connected to its
//! repository.

use std::num::NonZeroU64;

use super::*;
use crate::attachments::links::Reader;
use crate::plan::{NamedIssue, SquadStore, Wait};
use crate::project::ProjectStore;
use crate::repo_account::{Cli, RepoRef};
use crate::tracker::{
    ISSUE_FORMS, IssueRead, IssueResolver, ResolvedIssue, Slot, TrackerConfig, TrackerRef,
};

/// How much of a pull request's diff and body the model reads, in characters: the diff less
/// when the rest of `read_pull_request`'s answer leaves it less room in a tool's result.
const MAX_DIFF_CHARS: usize = 40_000;
const MAX_BODY_CHARS: usize = 10_000;
/// The lead tool that reads one file a pull request changes: its patch, or the whole file at
/// the pull request's head, a page at a time.
pub(super) const READ_FILE: &str = "read_pull_request_file";
/// The most characters a page [`READ_FILE`] reads has: no more than the diff
/// `read_pull_request` shows, so a page is never cut.
pub(super) const PAGE_CHARS: usize = MAX_DIFF_CHARS;
/// The files a page of GitHub's files API lists, and its pages: it lists 3,000 files at most.
const FILES_PER_PAGE: usize = 100;
const MAX_FILE_PAGES: usize = 30;
/// How many pull requests' lists of files a turn keeps (see [`FileLists`]).
const KEPT_LISTS: usize = 4;
/// How many characters of the files a pull request changes, as `read_pull_request` lists them
/// (a line each), a page of their list has: `read_pull_request` shows the first, so a long list
/// can't fill its answer, and [`READ_FILE`] in mode files reads each.
const LIST_CHARS: usize = 20_000;
/// How many characters of paths `read_pull_request` names the files its diff leaves out in,
/// and a refused [`READ_FILE`] call the files the pull request changes in, before saying how
/// many more there are.
const MAX_LEFT_OUT_CHARS: usize = 2_000;
const MAX_CHANGED_CHARS: usize = 20_000;
/// What ends a diff `read_pull_request` cuts.
const CUT_MARK: &str = "[... cut here: diff_note says where, and how to read the rest]";
/// The room kept in a tool's result for what may lengthen `read_pull_request`'s answer once its
/// diff is cut to fit: a note about the cut naming the files it leaves out, and secrets
/// redacted.
const ROOM_KEPT: usize = MAX_LEFT_OUT_CHARS + 2_000;

/// The arguments of tool `tool`'s call with `args` in a session of `project`, their issue
/// written as its number and its repository (`repo`), with the issue they name, unless nothing
/// here says where it is (#4430). The model may write it in any of [`ISSUE_FORMS`].
///
/// In a project it is the issue [`IssueResolver`] says, and its repository is written with its
/// host. So is one whose reference names its host, in any session. An error when the project
/// doesn't settle which repository it is in, or no account can read it: GitHub isn't asked.
/// Without a project, `#N` stays the tracker's, and `owner/repo#N` that repository's on the
/// profile's GitHub host.
pub(super) fn issue_args(
    profile: &Profile,
    project: Option<&str>,
    peers: &[PeerInfo],
    tool: &str,
    args: &Value,
) -> Result<(Value, Option<ResolvedIssue>)> {
    let keys: &[&str] = match tool {
        "read_issue" => &["issue", "number"],
        "close_issue" => &["number"],
        "run_plan_after" => &["issue"],
        _ => &[],
    };
    let mut given = keys
        .iter()
        .filter_map(|key| args.get(*key).filter(|value| !value.is_null()));
    let Some(first) = given.next() else {
        // The tool says what is missing.
        return Ok((args.clone(), None));
    };
    let named = named_issue(first, args)?;
    if let Some(second) = given.next()
        && named_issue(second, args)? != named
    {
        bail!("give the issue once: issue says {first}, and number says {second}");
    }
    let resolved = if project.is_some() || named.host().is_some() {
        let project = project
            .map(|name| {
                let store = ProjectStore::load(&profile.projects_path())?;
                store.find(name).cloned()
            })
            .transpose()?;
        let resolver = IssueResolver::new(profile, project.as_ref(), peers)?;
        resolver.place(&named).with_context(|| {
            format!("{named} doesn't say which repository: unless the owner said, ask them which")
        })?;
        Some(resolver.resolve(&named)?)
    } else {
        None
    };
    let repo = match &resolved {
        Some(issue) => Some(issue.repo.to_string()),
        None => named.repo().map(str::to_owned),
    };
    let mut args = args.clone();
    if let Some(fields) = args.as_object_mut() {
        let key = if tool == "run_plan_after" {
            "issue"
        } else {
            fields.remove("issue");
            "number"
        };
        fields.insert(key.to_owned(), json!(named.number()));
        if let Some(repo) = repo {
            fields.insert("repo".to_owned(), json!(repo));
        }
    }
    let (args, issue) = (args, resolved.or_else(|| read_here(profile, &named)));
    Ok((args, issue))
}

/// The issue `read_issue` reads for `named`, which names no host, in a session without a
/// project: see [`issue_repository`].
fn read_here(profile: &Profile, named: &NamedIssue) -> Option<ResolvedIssue> {
    Some(ResolvedIssue {
        repo: issue_repository(profile, named.repo())?,
        number: named.number(),
    })
}

/// The repository of an issue whose tool names it `repo`, as [`issue_args`] writes it: on the
/// host it names, else on the profile's GitHub host; without one, this agent's tracker. None
/// when that isn't known here.
pub(super) fn issue_repository(profile: &Profile, repo: Option<&str>) -> Option<RepoRef> {
    if let Some(issue) = on_host(repo, 0) {
        return Some(issue.repo);
    }
    let config = TrackerConfig::for_board(profile, repo, Slot::Main).ok()?;
    Some(config.repository())
}

/// The issue that `call`, kept before its turn's list said what it read (see
/// [`ToolCall::read`]), read with `read_issue`: the one its answer names first (see
/// [`read_on_host`]), else the one its arguments name (see [`read_here`]). None for any other
/// call, and for one that failed.
fn issue_read(profile: &Profile, call: &ToolCall) -> Option<ResolvedIssue> {
    if call.name != "read_issue" || call.error {
        return None;
    }
    let first = call.result.trim_start().strip_prefix('{')?.trim_start();
    if let Some(issue) = first.strip_prefix("\"issue\":") {
        let issue = String::deserialize(&mut serde_json::Deserializer::from_str(issue)).ok()?;
        return whole(&issue);
    }
    let args = &call.arguments;
    let given = ["issue", "number"]
        .iter()
        .find_map(|key| args.get(*key).filter(|value| !value.is_null()))?;
    read_here(profile, &named_issue(given, args).ok()?)
}

/// Under this, the answers of `board_items`, `read_issue` and `draft_plan` name the issues whose
/// text or titles they give the lead, or a draft will: one of each repository, with its host. It
/// comes first, and the session keeps it whole beside the answer it cuts (see [`read_in`]).
const READ: &str = "read_from";

/// `answer`, naming first the `issues` it is from (see [`READ`]).
pub(super) fn read_from(issues: &[ResolvedIssue], answer: Value) -> Value {
    let issues: Vec<String> = issues.iter().map(ToString::to_string).collect();
    let mut said = serde_json::Map::from_iter([(READ.to_owned(), json!(issues))]);
    if let Value::Object(answer) = answer {
        said.extend(answer);
    }
    Value::Object(said)
}

/// The issues whose text or titles `answer`, `read_issue`'s of `issue`, has: `issue`, then the
/// first of each other repository its sub-issues and needs are in.
pub(super) fn with_related(issue: Option<ResolvedIssue>, answer: &Value) -> Vec<ResolvedIssue> {
    let titled = on_board(issue.as_ref().map(|issue| &issue.repo), answer);
    first_of_each(issue.into_iter().chain(titled))
}

/// The issues and pull requests whose titles `board`, `board_items`' or `read_issue`'s answer,
/// has, their sub-issues and needs among them: the first of each repository. One without an
/// address is in `tracker`, or in the repository it names, on its host unless it names another.
pub(super) fn on_board(tracker: Option<&RepoRef>, board: &Value) -> Vec<ResolvedIssue> {
    let mut found = Vec::new();
    let mut unseen = vec![board];
    while let Some(value) = unseen.pop() {
        match value {
            Value::Array(values) => unseen.extend(values.iter().rev()),
            Value::Object(fields) => {
                if let Some(number) = fields.get("number").and_then(Value::as_u64)
                    && fields.get("title").is_some_and(Value::is_string)
                {
                    let text = |key: &str| fields.get(key).and_then(Value::as_str);
                    let repo = text("url").and_then(repo_of_address).or_else(|| {
                        let tracker = tracker?;
                        let named = text("repo").unwrap_or(&tracker.slug);
                        let (host, slug) = crate::plan::split_tracker_host(named);
                        Some(RepoRef {
                            host: host.unwrap_or(&tracker.host).to_owned(),
                            slug: slug.to_owned(),
                        })
                    });
                    found.extend(repo.map(|repo| ResolvedIssue { repo, number }));
                }
                unseen.extend(fields.values().rev());
            }
            _ => {}
        }
    }
    first_of_each(found)
}

/// The repository of the issue or pull request at `url`.
fn repo_of_address(url: &str) -> Option<RepoRef> {
    let (_, address) = url.split_once("://")?;
    let mut parts = address.split('/').filter(|part| !part.is_empty());
    let (host, owner, name) = (parts.next()?, parts.next()?, parts.next()?);
    Some(RepoRef {
        host: host.to_ascii_lowercase(),
        slug: format!("{owner}/{name}"),
    })
}

/// The first of `issues` in each repository.
fn first_of_each(issues: impl IntoIterator<Item = ResolvedIssue>) -> Vec<ResolvedIssue> {
    let mut repos = HashSet::new();
    issues
        .into_iter()
        .filter(|issue| repos.insert(issue.repo.to_string().to_ascii_lowercase()))
        .collect()
}

/// The issues whose text session `session` was given by its lead tools, in an earlier turn or
/// by `this_turn`'s calls: those it read with `read_issue`, their sub-issues and needs, those it
/// saw on the board, and those it had a plan drafted for. The first of each repository.
pub(super) fn session_read<'a>(
    profile: &Profile,
    session: Option<&'a Session>,
    this_turn: impl IntoIterator<Item = &'a ToolCall>,
) -> Vec<ResolvedIssue> {
    let earlier = session.into_iter().flat_map(|session| &session.messages);
    let calls = earlier.flat_map(|message| &message.tools).chain(this_turn);
    first_of_each(calls.flat_map(|call| match call.name.as_str() {
        _ if !call.error && !call.read.is_empty() => {
            call.read.iter().filter_map(|issue| whole(issue)).collect()
        }
        // Kept before the list said what each call read.
        "board_items" | "draft_plan" if !call.error => named_first(&call.result),
        _ => issue_read(profile, call).into_iter().collect(),
    }))
}

/// What [`ToolCall::read`] keeps of tool `tool`'s answer `result`, given uncut: the issues it
/// names under [`READ`].
pub(super) fn read_in(tool: &str, result: &str) -> Vec<String> {
    if !matches!(tool, "board_items" | "read_issue" | "draft_plan") {
        return Vec::new();
    }
    let read = named_first(result);
    read.iter().map(ToString::to_string).collect()
}

/// The issue `text` names whole: `host/owner/repo#N`.
fn whole(text: &str) -> Option<ResolvedIssue> {
    let (repo, number) = text.rsplit_once('#')?;
    on_host(Some(repo), number.parse().ok()?)
}

/// The issues `result` names under [`READ`]: those before the cut of one cut there.
fn named_first(result: &str) -> Vec<ResolvedIssue> {
    let list = result
        .trim_start()
        .strip_prefix('{')
        .and_then(|fields| fields.trim_start().strip_prefix(&format!("\"{READ}\":")))
        .and_then(|list| list.split(']').next());
    let named = list.unwrap_or_default().split('"').skip(1).step_by(2);
    named.filter_map(whole).collect()
}

/// Refuses plan `text`, written in a session of `project`, when it has no `project:` line and an
/// issue it names without a host is another one than with it (#4430): `#N` would be in this
/// agent's own tracker, while the session means its project's. A plan that doesn't parse has
/// its own error.
pub(super) fn check_plans_issues(
    profile: &Profile,
    project: Option<&str>,
    peers: &[PeerInfo],
    squads: &SquadStore,
    text: &str,
) -> Result<()> {
    let (Some(name), Ok(plan)) = (project, Plan::parse(text)) else {
        return Ok(());
    };
    if plan.project.is_some() {
        return Ok(());
    }
    let in_project = Plan {
        project: Some(name.to_owned()),
        ..plan.clone()
    };
    let written = issues_without_host(profile, &plan, peers, squads);
    let meant = issues_without_host(profile, &in_project, peers, squads);
    for ((issue, written), (_, meant)) in written.into_iter().zip(meant) {
        let meant = meant.with_context(|| {
            format!("the plan names {issue}, and this session plans in project {name}")
        })?;
        if !written.is_ok_and(|written| written.same(&meant)) {
            bail!(
                "in this session {issue} is {meant}, but not in a plan that names no project: \
                 start the plan with `project: {name}`, or write the issue with its host"
            );
        }
    }
    Ok(())
}

/// Each reference of `plan` to an issue that names no host (its `track:`, its steps' `issue=`
/// and its `wait:` lines, in that order), with the issue it names in the plan.
fn issues_without_host<'a>(
    profile: &Profile,
    plan: &'a Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<(&'a NamedIssue, Result<ResolvedIssue>)> {
    let repos = crate::tracker::work_repositories(profile, plan, peers, squads);
    let waited = |issue: &NamedIssue| -> Result<ResolvedIssue> {
        let tracker = crate::tracker::plans_tracker(profile, plan, &repos)?
            .context("no tracker says which repository it is in")?;
        Ok(ResolvedIssue {
            repo: RepoRef {
                slug: issue.repo().unwrap_or(&tracker.slug).to_owned(),
                host: tracker.host,
            },
            number: issue.number(),
        })
    };
    let mut named = Vec::new();
    if let Some(issue) = plan.run_issue() {
        let resolver = IssueResolver::for_run_issue(profile, plan, &repos);
        named.push((issue, resolver.and_then(|resolver| resolver.place(issue))));
    }
    for issue in plan.steps.iter().filter_map(|step| step.issue.as_ref()) {
        let resolver = IssueResolver::for_steps(profile, plan, &repos);
        named.push((issue, resolver.and_then(|resolver| resolver.place(issue))));
    }
    for wait in &plan.waits {
        if let Wait::Issue(issue) = wait {
            named.push((issue, waited(issue)));
        }
    }
    named.retain(|(issue, _)| issue.host().is_none());
    named
}

/// The issue `value` names, with the repository `args` give beside it (`repo`), if they do.
fn named_issue(value: &Value, args: &Value) -> Result<NamedIssue> {
    let repo = issue_repo_arg(args)?;
    let parse = |text: &str| {
        crate::tracker::parse_issue_ref(text)?
            .with_context(|| format!("{text:?} names no issue: write {ISSUE_FORMS}"))
    };
    let named = match (changes::number_value(value), value.as_str()) {
        (Some(number), _) => NamedIssue::Local(number),
        (None, Some(text)) => parse(text)?,
        (None, None) => bail!("give the issue as {ISSUE_FORMS}, not {value}"),
    };
    let Some(repo) = repo else {
        return Ok(named);
    };
    let (host, slug) = crate::plan::split_tracker_host(repo);
    let other = |ours: Option<&str>, theirs: Option<&str>| {
        ours.zip(theirs)
            .is_some_and(|(ours, theirs)| !ours.eq_ignore_ascii_case(theirs))
    };
    if other(named.repo(), Some(slug)) || other(named.host(), host) {
        bail!("give the issue's repository once: {named} isn't in {repo}");
    }
    if named.host().is_some() {
        return Ok(named);
    }
    parse(&format!("{repo}#{}", named.number()))
}

/// Whether the issue a `run_plan_after` call's `args` name, as the model wrote them, could be
/// issue `number` of `repo` (`owner/repo`, or `host/owner/repo`): what they leave out could be
/// its own.
pub(super) fn may_be_issue(args: &Value, repo: &str, number: u64) -> bool {
    let value = &args["issue"];
    let Ok(named) = named_issue(value, args) else {
        return changes::number_value(value) == Some(number);
    };
    let (host, slug) = crate::plan::split_tracker_host(repo);
    let same = |named: Option<&str>, own: Option<&str>| {
        named
            .zip(own)
            .is_none_or(|(named, own)| named.eq_ignore_ascii_case(own))
    };
    named.number() == number && same(named.repo(), Some(slug)) && same(named.host(), host)
}

/// The repository of an issue a tool's `args` give: `owner/repo`, or `host/owner/repo` for one
/// on that host.
pub(super) fn issue_repo_arg(args: &Value) -> Result<Option<&str>> {
    match args.get("repo").and_then(Value::as_str).map(str::trim) {
        Some(repo) if crate::plan::valid_tracker_repo(repo) => Ok(Some(repo)),
        _ => repo_arg(args),
    }
}

/// Issue `number` of `repo`, when `repo` names its host (`host/owner/repo`), as [`issue_args`]
/// writes the issues it resolved.
fn on_host(repo: Option<&str>, number: u64) -> Option<ResolvedIssue> {
    let (host, slug) = crate::plan::split_tracker_host(repo?);
    Some(ResolvedIssue {
        repo: RepoRef {
            host: host?.to_owned(),
            slug: slug.to_owned(),
        },
        number,
    })
}

/// `read_issue`'s answer of `issue`, read on its host with the account connected to its
/// repository. How to name it, and where its text may not go, come first: a long text can't push
/// them out of a tool's result.
async fn read_on_host(profile: &Profile, cli: &Cli, issue: &ResolvedIssue) -> Result<Value> {
    let (read, detail) = issue.read_with_detail(profile, cli).await?;
    let (host, repo) = (&issue.repo.host, &issue.repo);
    let mut answer = json!({
        "issue": issue.to_string(),
        "naming": format!(
            "Name it {issue}, in your answers and in plans. In its text, #N is {repo}#N, and \
             owner/repo#N is {host}/owner/repo#N."
        ),
        "private": read.private(),
    });
    if read.private() {
        let kept_from = kept_from(profile, cli, &read).await;
        if !kept_from.is_empty() {
            answer["keep_its_text_out_of"] = json!(kept_from);
        }
    }
    let Value::Object(mut detail) = serde_json::to_value(detail)? else {
        bail!("{issue} couldn't be shown");
    };
    detail.insert("repo".to_owned(), json!(repo.to_string()));
    detail.insert(
        "parent".to_owned(),
        json!(read.parent.as_ref().map(ToString::to_string)),
    );
    detail.insert("comments".to_owned(), json!(read.comments));
    if let Some(answer) = answer.as_object_mut() {
        answer.extend(detail);
    }
    Ok(answer)
}

/// The trackers this agent files issues in that the text of private issue `read` may not go to
/// (see [`IssueRead::may_go_to_tracker`]), each as its repository, a colon and why.
async fn kept_from(profile: &Profile, cli: &Cli, read: &IssueRead) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for slot in [Slot::Main, Slot::Tasks] {
        let Ok(Some(config)) = TrackerConfig::load(&slot.path(profile)) else {
            continue;
        };
        let tracker = TrackerRef::Github {
            host: config.host.clone(),
            repo: config.repo.clone(),
        };
        if let Err(why) = read.may_go_to_tracker(profile, &tracker, cli).await {
            let line = format!("{}/{}: {why:#}", config.host, config.repo);
            if !kept.contains(&line) {
                kept.push(line);
            }
        }
    }
    kept
}

/// Whether issue `number` of `slug` is open or how it closed, as `api` says.
async fn issue_state(
    api: &crate::tracker::GhApi,
    slug: &str,
    number: u64,
) -> Result<after::ItemState> {
    use after::ItemState;

    let issue = api
        .rest("GET", &format!("repos/{slug}/issues/{number}"), None)
        .await?;
    if issue.get("pull_request").is_some_and(|p| !p.is_null()) {
        bail!("{slug}#{number} is a pull request: give it as pull_request");
    }
    Ok(
        match (issue["state"].as_str(), issue["state_reason"].as_str()) {
            (Some("closed"), Some("not_planned" | "duplicate")) => ItemState::NotPlanned,
            // An issue closed before GitHub kept reasons has none.
            (Some("closed"), _) => ItemState::Completed,
            _ => ItemState::Open,
        },
    )
}

/// [`issue_state`] of `issue` on its host, with its repository as `host/owner/repo`.
async fn state_on_host(
    profile: &Profile,
    cli: &Cli,
    issue: &ResolvedIssue,
) -> Result<(String, after::ItemState)> {
    let api = crate::tracker::issues_api(profile, &issue.repo, cli).await?;
    let state = issue_state(&api, &issue.repo.slug, issue.number)
        .await
        .with_context(|| format!("reading {issue}"))?;
    Ok((issue.repo.to_string(), state))
}

/// [`issue_state`] of issue `number` of `repo`, asked of its host with the account connected to
/// it there: `owner/repo` is on `profile`'s host, and none is this agent's tracker. With its
/// repository as `repo` names it, or as [`crate::tracker::repo_on`] names the tracker's.
async fn named_issue_state(
    profile: &Profile,
    cli: &Cli,
    repo: Option<&str>,
    number: u64,
) -> Result<(String, after::ItemState)> {
    if let Some(issue) = on_host(repo, number) {
        return state_on_host(profile, cli, &issue).await;
    }
    let own = crate::tracker::own_host(profile);
    let (named, repo) = match repo {
        Some(slug) => {
            let repo = RepoRef {
                host: own,
                slug: slug.to_owned(),
            };
            (slug.to_owned(), repo)
        }
        None => {
            let path = crate::tracker::Slot::Main.path(profile);
            let config = crate::tracker::TrackerConfig::load(&path)?
                .context("this agent has no tracker: give the issue's repository as owner/name")?;
            let named = crate::tracker::repo_on(&own, &config.host, &config.repo);
            let repo = RepoRef {
                host: config.host,
                slug: config.repo,
            };
            (named, repo)
        }
    };
    let (_, state) = state_on_host(profile, cli, &ResolvedIssue { repo, number }).await?;
    Ok((named, state))
}

/// Whether pull request `number` of linked repository `repo` (none: `folder`'s) is open, merged
/// or closed, as its repository's own host says, asked with the account connected to it there;
/// with its repository as [`crate::tracker::repo_on`] names it.
async fn pull_on_host(
    profile: &Profile,
    cli: &Cli,
    folder: &str,
    repo: Option<&str>,
    number: u64,
) -> Result<(String, after::ItemState)> {
    let linked = linked(profile, folder, repo)?;
    let at = RepoRef {
        host: linked.host.to_ascii_lowercase(),
        slug: linked.slug,
    };
    let api = crate::tracker::issues_api(profile, &at, cli).await?;
    let pull = api
        .rest("GET", &format!("repos/{}/pulls/{number}", at.slug), None)
        .await
        .with_context(|| format!("reading pull request {at}#{number}"))?;
    let own = crate::tracker::own_host(profile);
    let named = crate::tracker::repo_on(&own, &at.host, &at.slug);
    Ok((named, pull_state(&pull).0))
}

/// [`mentions::kinds`] of `repo` on its host, with the account connected to it.
async fn kinds_on_host(
    profile: &Profile,
    cli: &Cli,
    repo: &RepoRef,
    numbers: &[u64],
) -> Result<Vec<(u64, Option<after::ItemKind>)>> {
    let api = crate::tracker::issues_api(profile, repo, cli).await?;
    super::mentions::kinds(&api, &repo.slug, numbers).await
}

/// What the lead tools read of GitHub: the tracker's board and issues, and pull requests. An
/// issue's `repo` is `owner/name`, or `host/owner/name` for one read on that host with the
/// account connected to it.
#[async_trait]
pub(super) trait LeadGithub: Send + Sync {
    /// The board's items, as `GET /api/tracker/items` gives them.
    async fn board_items(&self, profile: &Profile) -> Result<Value>;
    /// Issue `number` of `repo` (none: the tracker's).
    async fn read_issue(&self, profile: &Profile, repo: Option<&str>, number: u64)
    -> Result<Value>;
    /// Why the text of `issue`, which the lead read, may not go to `tracker`, if it may not (see
    /// [`ResolvedIssue::kept_out_of`]).
    async fn kept_out_of(
        &self,
        profile: &Profile,
        issue: &ResolvedIssue,
        tracker: &TrackerRef,
    ) -> Option<String>;
    /// Pull request `number` of `repo`, a linked repository (none: `folder`'s).
    async fn read_pull_request(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
    ) -> Result<Value>;
    /// GitHub's REST API as a lead reads the files a pull request of `repo`, a linked
    /// repository (none: `folder`'s), changes (see [`read_file`]): GET requests only, through
    /// the profile's GitHub account, with the repository's `owner/name`. Refused, before any
    /// request, for a repository this agent doesn't link.
    fn reader(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
    ) -> Result<(Arc<dyn Reader>, String)>;
    /// Files `issue` in the tracker's repository (see [`crate::tracker::Tracker::file_issue`]).
    async fn file_issue(&self, profile: &Profile, issue: &IssueToFile) -> Result<Filed>;
    /// Posts `review` on its pull request of `repo`, a linked repository (none: `folder`'s),
    /// through the profile's GitHub account. It never approves.
    async fn review_pull_request(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        review: &Review,
    ) -> Result<Posted>;
    /// Whether issue or pull request `number` of `repo` is open or how it closed, with its
    /// repository. An issue's `repo` defaults to the tracker's; a pull request's must be a
    /// linked repository (none: `folder`'s), and is asked of that repository's own host.
    async fn item_state(
        &self,
        profile: &Profile,
        folder: &str,
        kind: after::ItemKind,
        repo: Option<&str>,
        number: u64,
    ) -> Result<(String, after::ItemState)>;
    /// How pull request `number` of `repo`, a linked repository (none: `folder`'s), is now: open,
    /// or when it merged or closed, with its address and title (#2339).
    async fn pull_request_state(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
    ) -> Result<PullState>;
    /// GitHub's APIs as releases of `repo` (none: the tracker's) are read and published, with
    /// the account this agent uses for it, and the repository (see
    /// [`crate::release_publish::account_api`]).
    async fn releases(
        &self,
        profile: &Profile,
        repo: Option<&str>,
    ) -> Result<(Arc<dyn crate::release_publish::GitHub>, RepoRef)>;
    /// The latest completed run of each workflow pushed to the default branch of each
    /// repository this agent links (one request each), for the session keeping watch (see
    /// [`super::watch`]).
    async fn main_runs(&self, profile: &Profile) -> Result<Vec<MainRun>>;
    /// The latest run of check `check` on the head of pull request `number` of `repo`, a
    /// linked repository (none: `folder`'s), with the pull request's address and head; refused
    /// when the pull request isn't open or its head has no such check.
    async fn check_run(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
        check: &str,
    ) -> Result<CheckRun>;
    /// Re-runs `run`'s GitHub Actions job, with the jobs that need it, through the profile's
    /// GitHub account; refused when GitHub doesn't start it.
    async fn rerun_check(&self, profile: &Profile, run: &CheckRun) -> Result<()>;
    /// Comments `comment` on issue `number` of `repo` (none: the tracker's) and closes it as
    /// completed, its board item Done; returns its address.
    async fn close_issue(
        &self,
        profile: &Profile,
        repo: Option<&str>,
        number: u64,
        comment: &str,
    ) -> Result<String>;
    /// What each of `numbers` is in `repo`, the tracker's repository or a project's
    /// (`host/owner/name`, see [`super::mentions`]):
    /// an issue or a pull request, or neither (none), as GitHub says to the profile's GitHub
    /// account. A number GitHub didn't answer for is left out.
    async fn kinds(
        &self,
        profile: &Profile,
        repo: &str,
        numbers: &[u64],
    ) -> Result<Vec<(u64, Option<after::ItemKind>)>>;
}

/// A check's latest run on the head of a pull request, as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckRun {
    /// The pull request's repository (`owner/name`), number and address.
    pub(super) repo: String,
    pub(super) number: u64,
    pub(super) pull_url: String,
    /// The pull request's head commit.
    pub(super) head: String,
    /// The check's name.
    pub(super) name: String,
    /// GitHub's word for how the run ended (`failure`, `cancelled`, `timed_out`, `success`…);
    /// none while it runs.
    pub(super) conclusion: Option<String>,
    /// The run's page.
    pub(super) url: String,
    /// Its GitHub Actions workflow run and job, when it is one: the job is what re-runs.
    pub(super) job: Option<(NonZeroU64, NonZeroU64)>,
}

/// The GitHub Actions workflow run and job of check run `run` (a check run of GitHub Actions
/// is its job, by id), when it is one: its page's address names the workflow run.
fn actions_job(run: &Value) -> Option<(NonZeroU64, NonZeroU64)> {
    if run.pointer("/app/slug").and_then(Value::as_str) != Some("github-actions") {
        return None;
    }
    let job = NonZeroU64::new(run["id"].as_u64()?)?;
    let page = run["details_url"]
        .as_str()
        .or_else(|| run["html_url"].as_str())?;
    let (_, rest) = page.split_once("/actions/runs/")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    Some((NonZeroU64::new(digits.parse().ok()?)?, job))
}

/// A workflow's latest completed run on the default branch of a linked repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MainRun {
    pub(super) repo: String,
    pub(super) branch: String,
    pub(super) workflow: String,
    pub(super) id: u64,
    /// GitHub's word for how it ended: `success`, `failure`, `cancelled`, `timed_out`…
    pub(super) conclusion: String,
    pub(super) head: String,
    pub(super) url: String,
}

impl MainRun {
    /// Whether it failed (a cancelled run didn't).
    pub(super) fn failed(&self) -> bool {
        matches!(
            self.conclusion.as_str(),
            "failure" | "timed_out" | "startup_failure"
        )
    }
}

/// A review posted.
#[derive(Debug, Clone, Serialize)]
pub(super) struct Posted {
    pub(super) repo: String,
    pub(super) url: String,
    /// Whether it requests changes (GitHub lets no one request changes on their own pull
    /// request: such a review is posted as a comment).
    pub(super) changes: bool,
}

/// A pull request as GitHub says it is now (see [`LeadGithub::pull_request_state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PullState {
    /// Its repository (`owner/name`), number, address and title.
    pub(super) repo: String,
    pub(super) number: u64,
    pub(super) url: String,
    pub(super) title: String,
    /// Open, merged, or closed without merging.
    pub(super) state: after::ItemState,
    /// When it merged or closed (Unix milliseconds), as GitHub says; none while it is open.
    pub(super) closed_ms: Option<u64>,
}

/// How pull request `pull` (GitHub's REST answer) is: open, merged or closed without merging,
/// and when it merged or closed.
fn pull_state(pull: &Value) -> (after::ItemState, Option<u64>) {
    use after::ItemState;

    let at = |key: &str| {
        let at = chrono::DateTime::parse_from_rfc3339(pull[key].as_str()?).ok()?;
        u64::try_from(at.timestamp_millis()).ok()
    };
    let merged = pull["merged"].as_bool() == Some(true) || pull["merged_at"].as_str().is_some();
    match (pull["state"].as_str(), merged) {
        (_, true) => (
            ItemState::Merged,
            at("merged_at").or_else(|| at("closed_at")),
        ),
        (Some("closed"), false) => (ItemState::ClosedUnmerged, at("closed_at")),
        _ => (ItemState::Open, None),
    }
}

/// Linked repository `repo`, on its host if it names one (none: `folder`'s): refused when this
/// agent links none such.
pub(super) fn linked(
    profile: &Profile,
    folder: &str,
    repo: Option<&str>,
) -> Result<crate::github::Repo> {
    let repos = crate::github::RepoStore::load(&profile.repos_path())?;
    let found = match repo {
        Some(named) => {
            let (host, slug) = crate::plan::split_tracker_host(named);
            repos
                .repos
                .iter()
                .find(|r| {
                    r.slug.eq_ignore_ascii_case(slug)
                        && host.is_none_or(|host| r.host.eq_ignore_ascii_case(host))
                })
                .with_context(|| format!("{named} isn't a repository this agent links"))?
        }
        None => repos.get(folder)?,
    };
    Ok(found.clone())
}

/// `repo` as [`linked`] finds it on the first of `hosts` this agent links it on; as it is when it
/// names its host, or is linked on none of them.
pub(super) fn linked_on<'a>(
    profile: &Profile,
    repo: &str,
    hosts: impl IntoIterator<Item = &'a str>,
) -> Result<String> {
    if crate::plan::split_tracker_host(repo).0.is_some() {
        return Ok(repo.to_owned());
    }
    let repos = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    let links = |host: &str| {
        repos
            .iter()
            .any(|r| r.slug.eq_ignore_ascii_case(repo) && r.host.eq_ignore_ascii_case(host))
    };
    let found = hosts.into_iter().find(|host| links(host));
    Ok(found.map_or_else(|| repo.to_owned(), |host| format!("{host}/{repo}")))
}

/// Linked repository `repo` (none: `folder`'s), with the profile's GitHub account: one this
/// agent doesn't link is refused first.
fn linked_repo(
    profile: &Profile,
    folder: &str,
    repo: Option<&str>,
) -> Result<(crate::github::Repo, crate::github::GithubCredentials)> {
    let repo = linked(profile, folder, repo)?;
    Ok((repo, profile.github()?))
}

/// [`LeadGithub`] with the profile's tracker, linked repositories and GitHub account.
pub(super) struct LiveGithub;

const PULL_REQUEST: &str = "query LeadPullRequest($owner: String!, $name: String!, \
    $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { \
    id number title url state isDraft body headRefName headRefOid baseRefName mergeable \
    reviewDecision author { login } } } }";

#[async_trait]
impl LeadGithub for LiveGithub {
    async fn releases(
        &self,
        profile: &Profile,
        repo: Option<&str>,
    ) -> Result<(Arc<dyn crate::release_publish::GitHub>, RepoRef)> {
        let repo = crate::release_publish::repository(profile, repo)?;
        let api = crate::release_publish::account_api(profile, &repo).await?;
        Ok((Arc::new(api), repo))
    }

    fn reader(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
    ) -> Result<(Arc<dyn Reader>, String)> {
        let (repo, creds) = linked_repo(profile, folder, repo)?;
        Ok((Arc::new(crate::tracker::GhApi::new(creds)), repo.slug))
    }

    async fn file_issue(&self, profile: &Profile, issue: &IssueToFile) -> Result<Filed> {
        crate::tracker::open_for(profile, issue.kind)
            .await?
            .context("this agent has no tracker: link one to file issues")?
            .file_issue(issue)
            .await
    }

    async fn kept_out_of(
        &self,
        profile: &Profile,
        issue: &ResolvedIssue,
        tracker: &TrackerRef,
    ) -> Option<String> {
        issue.kept_out_of(profile, tracker, &Cli::gh()).await
    }

    async fn board_items(&self, profile: &Profile) -> Result<Value> {
        let tracker = crate::tracker::open(profile, crate::tracker::Slot::Main)
            .await?
            .context("this agent has no tracker")?;
        let found = tracker.items().await?;
        Ok(json!({
            "items": found.items,
            "notes": found.notes,
            "board": tracker.board.as_ref().map(|b| json!({ "title": b.title, "url": b.url })),
            "repo": tracker.config.repo,
        }))
    }

    async fn read_issue(
        &self,
        profile: &Profile,
        repo: Option<&str>,
        number: u64,
    ) -> Result<Value> {
        if let Some(issue) = on_host(repo, number) {
            return read_on_host(profile, &Cli::gh(), &issue).await;
        }
        let tracker = match repo {
            Some(repo) => {
                crate::tracker::open_repo(profile, repo, crate::tracker::Slot::Main).await?
            }
            None => crate::tracker::open(profile, crate::tracker::Slot::Main)
                .await?
                .context("this agent has no tracker: give the issue's repository as owner/name")?,
        };
        let detail = tracker
            .issue_detail(number)
            .await?
            .with_context(|| format!("there is no issue #{number} in {}", tracker.config.repo))?;
        Ok(serde_json::to_value(detail)?)
    }

    async fn read_pull_request(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
    ) -> Result<Value> {
        use crate::tracker::Api as _;

        let (repo, creds) = linked_repo(profile, folder, repo)?;
        let (owner, name) = repo.slug.split_once('/').unwrap_or_default();
        let api = crate::tracker::GhApi::new(creds.clone());
        let data = crate::pulls::reviews::confirmed(
            api.graphql(
                PULL_REQUEST,
                json!({ "owner": owner, "name": name, "number": number }),
            )
            .await?,
        )?;
        let pull = data
            .pointer("/repository/pullRequest")
            .filter(|p| !p.is_null())
            .with_context(|| format!("there is no pull request #{number} in {}", repo.slug))?;
        let text = |key: &str| pull.get(key).and_then(Value::as_str).unwrap_or_default();
        let mut notes = Vec::new();
        let (checks, failed) =
            match crate::pulls::ci::lead_checks(&repo, &creds, number, text("headRefOid")).await {
                Ok((checks, failed)) => (
                    serde_json::to_value(checks)?,
                    failed.map(|(name, log)| json!({ "name": name, "log_tail": log })),
                ),
                Err(e) => {
                    notes.push(format!("Couldn't read the checks: {e:#}"));
                    (Value::Null, None)
                }
            };
        let threads = match crate::pulls::reviews::read(&repo.slug, &creds, text("id"), false).await
        {
            Ok(threads) => {
                let open: Vec<_> = threads.candidates.iter().chain(&threads.replied).collect();
                serde_json::to_value(open)?
            }
            Err(e) => {
                notes.push(format!("Couldn't read the review threads: {e:#}"));
                Value::Null
            }
        };
        let read = PullRead {
            slug: &repo.slug,
            number,
            pull,
            checks,
            failed,
            threads,
            notes,
        };
        pull_answer(&api, read).await
    }

    async fn review_pull_request(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        review: &Review,
    ) -> Result<Posted> {
        let (repo, creds) = linked_repo(profile, folder, repo)?;
        let api = crate::tracker::GhApi::new(creds);
        let endpoint = format!("repos/{}/pulls/{}/reviews", repo.slug, review.number);
        let comments: Vec<Value> = review
            .comments
            .iter()
            .map(|c| {
                let mut comment = json!({
                    "path": c.path,
                    "line": c.line,
                    "side": c.side,
                    "body": c.body,
                });
                if let Some(start) = c.start_line {
                    comment["start_line"] = json!(start);
                    comment["start_side"] = json!(c.side);
                }
                comment
            })
            .collect();
        let body =
            |event: &str, text: &str| json!({ "event": event, "body": text, "comments": comments });
        let event = if review.changes {
            "REQUEST_CHANGES"
        } else {
            "COMMENT"
        };
        let (posted, changes) = match api
            .rest("POST", &endpoint, Some(&body(event, &review.body)))
            .await
        {
            Ok(posted) => (posted, review.changes),
            // GitHub lets no one request changes on their own pull request, as on the ones
            // this agent's plans open.
            Err(e) if review.changes && format!("{e:#}").contains("own pull request") => {
                let text = format!("**Changes requested.**\n\n{}", review.body);
                (
                    api.rest("POST", &endpoint, Some(&body("COMMENT", &text)))
                        .await?,
                    false,
                )
            }
            Err(e) => return Err(e),
        };
        Ok(Posted {
            repo: repo.slug,
            url: posted["html_url"].as_str().unwrap_or_default().to_owned(),
            changes,
        })
    }

    async fn item_state(
        &self,
        profile: &Profile,
        folder: &str,
        kind: after::ItemKind,
        repo: Option<&str>,
        number: u64,
    ) -> Result<(String, after::ItemState)> {
        let cli = Cli::gh();
        match kind {
            after::ItemKind::PullRequest => pull_on_host(profile, &cli, folder, repo, number).await,
            after::ItemKind::Issue => named_issue_state(profile, &cli, repo, number).await,
        }
    }

    async fn pull_request_state(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
    ) -> Result<PullState> {
        let (repo, creds) = linked_repo(profile, folder, repo)?;
        let pull = crate::tracker::GhApi::new(creds)
            .rest("GET", &format!("repos/{}/pulls/{number}", repo.slug), None)
            .await?;
        let (state, closed_ms) = pull_state(&pull);
        let text = |key: &str| pull[key].as_str().unwrap_or_default().to_owned();
        Ok(PullState {
            url: text("html_url"),
            title: text("title"),
            repo: repo.slug,
            number,
            state,
            closed_ms,
        })
    }

    async fn main_runs(&self, profile: &Profile) -> Result<Vec<MainRun>> {
        let repos = crate::github::RepoStore::load(&profile.repos_path())?;
        let mut linked: Vec<&crate::github::Repo> = Vec::new();
        for repo in &repos.repos {
            if !linked
                .iter()
                .any(|r| r.slug.eq_ignore_ascii_case(&repo.slug))
            {
                linked.push(repo);
            }
        }
        if linked.is_empty() {
            return Ok(Vec::new());
        }
        let api = crate::tracker::GhApi::new(profile.github()?);
        let mut runs = Vec::new();
        for repo in linked {
            let endpoint = format!(
                "repos/{}/actions/runs?branch={}&event=push&status=completed&per_page=50",
                repo.slug, repo.branch
            );
            let reply = api.rest("GET", &endpoint, None).await?;
            // Newest first: the first of each workflow is its latest.
            let mut named = HashSet::new();
            for run in reply["workflow_runs"].as_array().into_iter().flatten() {
                let text = |key: &str| run[key].as_str().unwrap_or_default().to_owned();
                let workflow = text("name");
                if workflow.is_empty() || !named.insert(workflow.clone()) {
                    continue;
                }
                runs.push(MainRun {
                    repo: repo.slug.clone(),
                    branch: repo.branch.clone(),
                    workflow,
                    id: run["id"].as_u64().unwrap_or_default(),
                    conclusion: text("conclusion"),
                    head: text("head_sha"),
                    url: text("html_url"),
                });
            }
        }
        Ok(runs)
    }

    async fn check_run(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
        check: &str,
    ) -> Result<CheckRun> {
        let (repo, creds) = linked_repo(profile, folder, repo)?;
        let api = crate::tracker::GhApi::new(creds);
        let slug = &repo.slug;
        let pull = api
            .rest("GET", &format!("repos/{slug}/pulls/{number}"), None)
            .await?;
        if pull["state"].as_str() != Some("open") {
            bail!("pull request {slug}#{number} isn't open");
        }
        let head = pull
            .pointer("/head/sha")
            .and_then(Value::as_str)
            .context("GitHub didn't say the pull request's head")?
            .to_owned();
        let runs = api
            .rest(
                "GET",
                &format!("repos/{slug}/commits/{head}/check-runs?per_page=100"),
                None,
            )
            .await?;
        let short: String = head.chars().take(7).collect();
        let run = runs["check_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|run| {
                run["name"]
                    .as_str()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(check.trim()))
            })
            .max_by_key(|run| run["id"].as_u64().unwrap_or_default())
            .with_context(|| {
                format!("pull request {slug}#{number} has no check {check:?} on its head {short}")
            })?;
        let text = |key: &str| run[key].as_str().unwrap_or_default().to_owned();
        Ok(CheckRun {
            repo: slug.clone(),
            number,
            pull_url: pull["html_url"].as_str().unwrap_or_default().to_owned(),
            head,
            name: text("name"),
            conclusion: (run["status"].as_str() == Some("completed"))
                .then(|| run["conclusion"].as_str().map(str::to_owned))
                .flatten(),
            url: text("html_url"),
            job: actions_job(run),
        })
    }

    async fn rerun_check(&self, profile: &Profile, run: &CheckRun) -> Result<()> {
        use crate::github::JobRerun;

        let (workflow, job) = run.job.with_context(|| {
            format!(
                "check `{}` isn't a GitHub Actions job, which a lead re-runs",
                run.name
            )
        })?;
        match profile
            .github()?
            .rerun_job(&run.repo, workflow, job)
            .await?
        {
            JobRerun::Started => Ok(()),
            JobRerun::RunUnfinished => bail!(
                "GitHub re-runs a job only once its workflow run has finished: try again once it \
                 has"
            ),
            JobRerun::Refused(why) => bail!("GitHub refused to re-run it: {why}"),
        }
    }

    async fn close_issue(
        &self,
        profile: &Profile,
        repo: Option<&str>,
        number: u64,
        comment: &str,
    ) -> Result<String> {
        if let Some(issue) = on_host(repo, number) {
            return issue.close_completed(profile, &Cli::gh(), comment).await;
        }
        let tracker = match repo {
            Some(repo) => {
                crate::tracker::open_repo(profile, repo, crate::tracker::Slot::Main).await?
            }
            None => crate::tracker::open(profile, crate::tracker::Slot::Main)
                .await?
                .context("this agent has no tracker: give the issue's repository as owner/name")?,
        };
        tracker.close_completed(number, comment).await
    }

    async fn kinds(
        &self,
        profile: &Profile,
        repo: &str,
        numbers: &[u64],
    ) -> Result<Vec<(u64, Option<after::ItemKind>)>> {
        if let Some(any) = on_host(Some(repo), 1) {
            return kinds_on_host(profile, &Cli::gh(), &any.repo, numbers).await;
        }
        let path = crate::tracker::Slot::Main.path(profile);
        let tracker = crate::tracker::TrackerConfig::load(&path)?
            .filter(|tracker| tracker.repo.eq_ignore_ascii_case(repo))
            .with_context(|| format!("{repo} is no longer this agent's tracker"))?;
        let creds = profile.github()?;
        if !tracker.host.eq_ignore_ascii_case(&creds.host) {
            bail!(
                "tracker {repo} is on {}, but profile '{}' is signed in to GitHub on {}",
                tracker.host,
                profile.name,
                creds.host
            );
        }
        let api = crate::tracker::GhApi::new(creds);
        super::mentions::kinds(&api, &tracker.repo, numbers).await
    }
}

/// What `read_pull_request` read of a pull request besides the files it changes.
struct PullRead<'a> {
    /// Its repository (`owner/name`) and number.
    slug: &'a str,
    number: u64,
    /// The pull request, as GitHub's GraphQL API gives it ([`PULL_REQUEST`]).
    pull: &'a Value,
    /// Its checks, and the failed one to look at first, with its job's log.
    checks: Value,
    failed: Option<Value>,
    /// Its open review threads.
    threads: Value,
    /// What couldn't be read.
    notes: Vec<String>,
}

/// `read_pull_request`'s answer of `read`, with the files the pull request changes, read through
/// `reader` (see [`shown_files`]): the notes and the files come before the body, checks, threads
/// and diff, and the diff gets the room the rest of the answer leaves in a tool's result.
async fn pull_answer(reader: &dyn Reader, read: PullRead<'_>) -> Result<Value> {
    let PullRead {
        slug,
        number,
        pull,
        checks,
        failed,
        threads,
        mut notes,
    } = read;
    let changed = match changed_files(reader, slug, number).await {
        Ok(changed) => Some(changed),
        Err(e) => {
            notes.push(format!("Couldn't list the files it changes: {e:#}"));
            None
        }
    };
    let text = |key: &str| pull.get(key).and_then(Value::as_str).unwrap_or_default();
    let shown = |room: usize| {
        changed
            .as_ref()
            .map(|changed| shown_files(slug, number, changed, room))
            .unwrap_or_default()
    };
    // The notes and the files come before the body, checks, threads and diff: nothing after
    // them in the answer can push them out of a tool's result.
    let answer = |shown: Shown| {
        json!({
            "repo": slug,
            "number": number,
            "title": text("title"),
            "url": text("url"),
            "state": text("state").to_ascii_lowercase(),
            "draft": pull.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
            "author": pull.pointer("/author/login"),
            "head": text("headRefName"),
            "base": text("baseRefName"),
            "mergeable": text("mergeable"),
            "review_decision": pull.get("reviewDecision"),
            "diff_note": shown.note,
            "files_note": shown.files_note,
            "files": shown.files,
            "body": develop::cut(text("body"), MAX_BODY_CHARS),
            "checks": checks,
            "failed_check": failed,
            "review_threads": threads,
            "diff": shown.diff,
            "notes": notes,
        })
    };
    // The diff gets the room the rest of the answer leaves in a tool's result, so the result is
    // never cut short of where the diff's note says it stops.
    let rest = serde_json::to_string_pretty(&answer(shown(0)))?
        .chars()
        .count();
    let room = tools::MAX_TOOL_TEXT.saturating_sub(rest + ROOM_KEPT);
    Ok(answer(shown(room)))
}

/// A file a pull request changes, as GitHub's files API lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChangedFile {
    path: String,
    /// Its path before, when the pull request renames or copies it.
    previous: Option<String>,
    /// GitHub's word for how it changes: `added`, `removed`, `modified`, `renamed`…
    status: String,
    additions: u64,
    deletions: u64,
    /// Its patch; none when GitHub gives none: for a binary file, one too large, or one whose
    /// lines didn't change.
    patch: Option<String>,
}

/// The lines of a file's part of a diff before its patch (see [`ChangedFile::section`]).
const HEADER_LINES: usize = 3;

impl ChangedFile {
    /// The file GitHub's files API lists as `file`.
    fn of(file: &Value) -> Result<Self> {
        let text = |key: &str| file.get(key).and_then(Value::as_str).map(str::to_owned);
        let count = |key: &str| file.get(key).and_then(Value::as_u64).unwrap_or_default();
        Ok(Self {
            path: text("filename").context("GitHub didn't name a file the pull request changes")?,
            previous: text("previous_filename"),
            status: text("status").unwrap_or_else(|| "modified".to_owned()),
            additions: count("additions"),
            deletions: count("deletions"),
            patch: text("patch"),
        })
    }

    /// How it changes, in words: `modified`, or `renamed from src/old.rs`.
    fn change(&self) -> String {
        match &self.previous {
            Some(previous) => format!("{} from {previous}", self.status),
            None => self.status.clone(),
        }
    }

    /// How `read_pull_request` lists it: `src/app.rs: modified, +12 -3`, saying so when GitHub
    /// gives no patch for it.
    fn listed(&self) -> String {
        let patch = if self.patch.is_some() {
            ""
        } else {
            ", no patch"
        };
        format!(
            "{}: {}, +{} -{}{patch}",
            self.path,
            self.change(),
            self.additions,
            self.deletions
        )
    }

    /// Its part of a diff, as git writes one: a header of [`HEADER_LINES`] lines, then its
    /// patch, each line ending with a newline; or, without a patch, why it has none.
    fn section(&self) -> String {
        let old = self.previous.as_deref().unwrap_or(&self.path);
        let mut text = format!("diff --git a/{old} b/{}\n", self.path);
        let Some(patch) = &self.patch else {
            text += &format!("({})\n", self.no_patch());
            return text;
        };
        let from = match self.status.as_str() {
            "added" => "/dev/null".to_owned(),
            _ => format!("a/{old}"),
        };
        let to = match self.status.as_str() {
            "removed" => "/dev/null".to_owned(),
            _ => format!("b/{}", self.path),
        };
        text += &format!("--- {from}\n+++ {to}\n{patch}");
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text
    }

    /// Why its part of a diff has no patch, and how to read it instead.
    fn no_patch(&self) -> String {
        if self.previous.is_some() && self.additions + self.deletions == 0 {
            return format!("{}, no line changed", self.change());
        }
        let why = "no patch: GitHub gives none for a binary file, one too large, or one whose \
                   lines didn't change";
        match self.status.as_str() {
            "removed" => why.to_owned(),
            _ => format!("{why}; {READ_FILE} with mode head reads it whole at the head"),
        }
    }
}

/// The files a pull request changes, in the order GitHub's files API lists them.
#[derive(Debug, Clone, Default)]
struct Changed {
    files: Vec<ChangedFile>,
    /// Whether GitHub listed them all: it lists 3,000 at most.
    complete: bool,
}

/// The files pull request `number` of `slug` changes, read through `reader`: every page of
/// GitHub's files API.
async fn changed_files(reader: &dyn Reader, slug: &str, number: u64) -> Result<Changed> {
    let mut files = Vec::new();
    for page in 1..=MAX_FILE_PAGES {
        let endpoint =
            format!("repos/{slug}/pulls/{number}/files?per_page={FILES_PER_PAGE}&page={page}");
        let listed = reader
            .get(&endpoint)
            .await
            .with_context(|| format!("listing the files pull request {slug}#{number} changes"))?;
        let listed = listed
            .as_array()
            .context("GitHub didn't list the files the pull request changes")?;
        for file in listed {
            files.push(ChangedFile::of(file)?);
        }
        if listed.len() < FILES_PER_PAGE {
            return Ok(Changed {
                files,
                complete: true,
            });
        }
    }
    Ok(Changed {
        files,
        complete: false,
    })
}

/// What `read_pull_request` shows of the files a pull request changes.
#[derive(Debug, Default)]
struct Shown {
    /// Each file, with its status, additions and deletions, in the files API's order: the first
    /// page of their list.
    files: Vec<String>,
    /// How many files it changes, and how to list those the first page leaves out; none when
    /// GitHub didn't list the files.
    files_note: Option<String>,
    /// Their patches in that order, as one diff, cut to fit.
    diff: String,
    /// What the diff holds: all of it, or where it was cut, which files it leaves out and how
    /// to read them; none when GitHub didn't list the files.
    note: Option<String>,
}

/// What `read_pull_request` shows of `changed`, the files pull request `number` of `slug`
/// changes: the first page of their list (see [`list_pages`]), and their patches as one diff
/// of at most [`MAX_DIFF_CHARS`] characters that takes at most `room` characters in JSON, cut
/// at the end of a line, and before a file when none of its patch fits.
fn shown_files(slug: &str, number: u64, changed: &Changed, room: usize) -> Shown {
    let pages = list_pages(&changed.files);
    let first = pages[0].clone();
    let files = changed.files[first.clone()]
        .iter()
        .map(ChangedFile::listed)
        .collect();
    let total = changed.files.len();
    let mut files_note = match (total, pages.len()) {
        (0, _) => "It changes no file.".to_owned(),
        (1, _) => "It changes 1 file, listed in files.".to_owned(),
        (_, 1) => format!("It changes {total} files, all listed in files."),
        (_, count) => format!(
            "It changes {total} files: files lists the first {} (page 1 of {count} of their \
             list). List the others with {}, a page at a time.",
            first.len(),
            list_call(slug, number, 2)
        ),
    };
    if !changed.complete {
        files_note += &format!(" {}", too_many_files());
    }
    let sections: Vec<String> = changed.files.iter().map(ChangedFile::section).collect();
    let room = room.saturating_sub(json_chars(CUT_MARK));
    let (mut diff, mut chars, mut json, mut lines) = (String::new(), 0, 0, 0);
    for (at, section) in sections.iter().enumerate() {
        let (start, start_chars, start_lines) = (diff.len(), chars, lines);
        for (shown, line) in section.split_inclusive('\n').enumerate() {
            let (more, more_json) = (line.chars().count(), json_chars(line));
            if chars + more <= MAX_DIFF_CHARS && json + more_json <= room {
                diff.push_str(line);
                chars += more;
                json += more_json;
                lines += 1;
                continue;
            }
            let shown = shown.saturating_sub(HEADER_LINES);
            if shown == 0 {
                diff.truncate(start);
                (chars, lines) = (start_chars, start_lines);
            }
            diff.push_str(CUT_MARK);
            let cut = Cut {
                at,
                shown,
                chars,
                lines,
            };
            let note = Some(cut.note(slug, number, &changed.files, &sections.concat()));
            return Shown {
                files,
                files_note: Some(files_note),
                diff,
                note,
            };
        }
    }
    let note = match changed.files.len() {
        0 => "It changes no file.",
        _ => "The diff below is whole: it has the patch GitHub gives of every file it changes.",
    };
    Shown {
        files,
        files_note: Some(files_note),
        diff,
        note: Some(note.to_owned()),
    }
}

/// What a list of the files a pull request changes says when GitHub listed only some.
fn too_many_files() -> String {
    format!(
        "GitHub lists at most {} files of a pull request: it may change more, which the list and \
         the diff leave out.",
        FILES_PER_PAGE * MAX_FILE_PAGES
    )
}

/// The pages `read_pull_request` and [`READ_FILE`] in mode files list `files` in, as ranges of
/// them: each as many files as [`LIST_CHARS`] characters of their lines hold (one at least),
/// one page for none.
fn list_pages(files: &[ChangedFile]) -> Vec<std::ops::Range<usize>> {
    let mut pages = Vec::new();
    let (mut start, mut chars) = (0, 0);
    for (at, file) in files.iter().enumerate() {
        let more = file.listed().chars().count() + 1;
        if at > start && chars + more > LIST_CHARS {
            pages.push(start..at);
            (start, chars) = (at, 0);
        }
        chars += more;
    }
    pages.push(start..files.len());
    pages
}

/// Where `read_pull_request` cut a diff: in file `at`, after `shown` lines of its patch (none:
/// before the file), `chars` characters and `lines` lines of the diff in.
struct Cut {
    at: usize,
    shown: usize,
    chars: usize,
    lines: usize,
}

impl Cut {
    /// What `read_pull_request` says of its diff, `whole` (of `files`, those pull request
    /// `number` of `slug` changes), cut here: where it stopped, which files it leaves out, and
    /// the [`READ_FILE`] calls that read them, a file at a time, or the rest of the diff a page
    /// at a time.
    fn note(&self, slug: &str, number: u64, files: &[ChangedFile], whole: &str) -> String {
        let (file, shown, chars) = (&files[self.at], self.shown, self.chars);
        let total = whole.chars().count();
        let path = &file.path;
        let each = read_call(slug, number, "<its path>", "patch", None);
        // How to read the `more` files left out after the one the note names.
        let others = |more: usize| match more {
            0 => String::new(),
            _ => format!(", and each other file it leaves out with {each}, giving its path"),
        };
        let mut note = match &file.patch {
            Some(patch) if shown > 0 => {
                let after = &files[self.at + 1..];
                let lines = patch.lines().count();
                // The page of its patch with its first line not shown.
                let page = pages(patch, PAGE_CHARS)
                    .iter()
                    .position(|page| page.last > shown)
                    .map_or(1, |at| at + 1);
                let rest = read_call(slug, number, path, "patch", Some(page));
                let mut note = format!(
                    "The diff below is cut after {chars} of its {total} characters, in {path}: \
                     it shows lines 1-{shown} of that file's {lines}-line patch, and leaves out \
                     {}. Read the rest of {path} with {rest}",
                    left_out(after, "after it")
                );
                if let Some(next) = after.first() {
                    note += &format!(
                        ", then the next file, {}, with {}{}",
                        next.path,
                        first_call(slug, number, next),
                        others(after.len() - 1)
                    );
                }
                note
            }
            // Nothing is shown: the cut is before the first file.
            _ if chars == 0 => format!(
                "The diff isn't shown: the rest of this answer leaves no room for its {total} \
                 characters. Read the first file, {path}, with {}{}",
                first_call(slug, number, file),
                others(files.len() - 1)
            ),
            _ => format!(
                "The diff below is cut after {chars} of its {total} characters, before {path}: \
                 it leaves out {}. Read {path} with {}{}",
                left_out(&files[self.at..], "from there on"),
                first_call(slug, number, file),
                others(files.len() - self.at - 1)
            ),
        };
        note.push_str(
            ". A long patch comes a page at a time, and mode head reads a file whole at the pull \
             request's head instead.",
        );
        // The page of the whole diff with its first line not shown.
        let pages = pages(whole, PAGE_CHARS);
        let at = pages
            .iter()
            .position(|page| page.last > self.lines)
            .unwrap_or_default();
        let (rest, below) = match self.lines {
            0 => ("the diff", String::new()),
            lines => (
                "the rest of the diff",
                format!("; the diff below has lines 1-{lines}"),
            ),
        };
        note += &format!(
            " To read {rest} in the fewest calls, read it a page at a time with {}: page {} of \
             {}, from line {} of its {} lines{below}.",
            diff_call(slug, number, at + 1),
            at + 1,
            pages.len(),
            pages[at].first,
            whole.lines().count()
        );
        note
    }
}

/// The [`READ_FILE`] call that reads `file` of pull request `number` of `slug` first: its
/// patch, or the whole file at the head when GitHub gives no patch for it.
fn first_call(slug: &str, number: u64, file: &ChangedFile) -> String {
    let mode = match (&file.patch, file.status.as_str()) {
        (None, status) if status != "removed" => "head",
        _ => "patch",
    };
    read_call(slug, number, &file.path, mode, None)
}

/// The files `left` that a cut diff leaves out, `place` (as "after it"), named.
fn left_out(left: &[ChangedFile], place: &str) -> String {
    let names = named(
        left.iter().map(|file| file.path.as_str()),
        MAX_LEFT_OUT_CHARS,
    );
    match left.len() {
        0 => "no other file".to_owned(),
        1 => format!("the file {place}: {names}"),
        n => format!("the {n} files {place}: {names}"),
    }
}

/// `paths` one after another, as many as `max` characters hold (one at least), then how many
/// more there are.
fn named<'a>(paths: impl ExactSizeIterator<Item = &'a str>, max: usize) -> String {
    let total = paths.len();
    let (mut text, mut chars, mut count) = (String::new(), 0, 0);
    for path in paths {
        let more = path.chars().count() + 2;
        if count > 0 && chars + more > max {
            break;
        }
        if count > 0 {
            text.push_str(", ");
        }
        text.push_str(path);
        chars += more;
        count += 1;
    }
    if count < total {
        text += &format!(" and {} more", total - count);
    }
    text
}

/// The [`READ_FILE`] call that reads `path` of pull request `number` of `slug` in `mode`, at
/// `page` (none: the first): the tool's name and its arguments, as JSON.
fn read_call(slug: &str, number: u64, path: &str, mode: &str, page: Option<usize>) -> String {
    let quoted = |text: &str| Value::from(text).to_string();
    let page = page
        .map(|page| format!(", \"page\": {page}"))
        .unwrap_or_default();
    format!(
        "{READ_FILE} {{\"repo\": {}, \"number\": {number}, \"path\": {}, \"mode\": {}{page}}}",
        quoted(slug),
        quoted(path),
        quoted(mode)
    )
}

/// The [`READ_FILE`] call that reads page `page` of the list of the files pull request
/// `number` of `slug` changes.
fn list_call(slug: &str, number: u64, page: usize) -> String {
    paged_call(slug, number, "files", page)
}

/// The [`READ_FILE`] call that reads page `page` of the whole diff of pull request `number` of
/// `slug`.
fn diff_call(slug: &str, number: u64, page: usize) -> String {
    paged_call(slug, number, "diff", page)
}

/// The [`READ_FILE`] call that reads page `page` of pull request `number` of `slug` in `mode`,
/// files or diff, which take no path.
fn paged_call(slug: &str, number: u64, mode: &str, page: usize) -> String {
    format!(
        "{READ_FILE} {{\"repo\": {}, \"number\": {number}, \"mode\": {}, \"page\": {page}}}",
        Value::from(slug),
        Value::from(mode)
    )
}

/// How many characters `text` takes in a JSON string, as serde_json writes it.
fn json_chars(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if c < ' ' => 6,
            _ => 1,
        })
        .sum()
}

/// What [`READ_FILE`] reads of a file a pull request changes, of their list, or of its diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileMode {
    /// Its patch, as GitHub's files API gives it.
    Patch,
    /// The whole file at the pull request's head commit, as GitHub's contents API gives it.
    Head,
    /// No one file: the list of the files the pull request changes, as `read_pull_request`
    /// lists them, a page at a time (see [`list_pages`]).
    Files,
    /// No one file: the diff `read_pull_request` shows, whole, a page at a time (see
    /// [`diff_page`]).
    Diff,
}

/// A [`READ_FILE`] call: page `page` (from 1) of file `path` of pull request `number`, read in
/// `mode` (of the list of its files in mode files, or of its whole diff in mode diff, with no
/// path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileRead {
    pub(super) number: u64,
    pub(super) path: String,
    pub(super) mode: FileMode,
    pub(super) page: usize,
}

impl FileRead {
    /// The call's arguments: `number`, `path` (but in modes files and diff), `mode` (`patch`,
    /// `head`, `files` or `diff`) and `page` (the first when left out).
    pub(super) fn parse(args: &Value) -> Result<Self> {
        let mode = match args.get("mode").and_then(Value::as_str).map(str::trim) {
            Some("patch") => FileMode::Patch,
            Some("head") => FileMode::Head,
            Some("files") => FileMode::Files,
            Some("diff") => FileMode::Diff,
            _ => bail!(
                "give the mode: \"patch\" for the file's patch, \"head\" for the whole file at \
                 the pull request's head, \"files\" for the list of the files it changes, or \
                 \"diff\" for its whole diff"
            ),
        };
        let page = match args.get("page") {
            None | Some(Value::Null) => 1,
            Some(page) => number_value(page)
                .and_then(|page| usize::try_from(page).ok())
                .context("give the page as a number from 1")?,
        };
        Ok(Self {
            number: number_arg(args)?,
            path: match mode {
                FileMode::Files | FileMode::Diff => String::new(),
                _ => text_arg(args, "path")?,
            },
            mode,
            page,
        })
    }
}

/// A page of a patch or file [`READ_FILE`] reads: its text, and its first and last lines.
struct Page<'a> {
    text: &'a str,
    first: usize,
    last: usize,
}

/// `text` in pages of at most `max` characters, each ending at the end of a line, but where a
/// line longer than a page is split: one at least (empty, for no text).
fn pages(text: &str, max: usize) -> Vec<Page<'_>> {
    let max = max.max(1);
    let mut pages = Vec::new();
    let (mut start, mut end, mut chars, mut first, mut last) = (0, 0, 0, 1, 1);
    for (at, line) in text.split_inclusive('\n').enumerate() {
        let number = at + 1;
        let mut rest = line;
        while !rest.is_empty() {
            let length = rest.chars().count();
            if chars + length <= max {
                if chars == 0 {
                    first = number;
                }
                end += rest.len();
                chars += length;
                last = number;
                break;
            }
            if chars == 0 {
                // A line longer than a page: as much of it as a page holds.
                let cut = rest
                    .char_indices()
                    .nth(max)
                    .map_or(rest.len(), |(cut, _)| cut);
                end += cut;
                first = number;
                last = number;
                rest = &rest[cut..];
            }
            pages.push(Page {
                text: &text[start..end],
                first,
                last,
            });
            start = end;
            chars = 0;
        }
    }
    if chars > 0 || pages.is_empty() {
        pages.push(Page {
            text: &text[start..end],
            first,
            last,
        });
    }
    pages
}

/// The files of the pull requests a turn reads with [`READ_FILE`], as GitHub listed them, each
/// with the head and base commits the pull request had then: listed again only once one of
/// them moves (see [`read_file`]).
#[derive(Default)]
pub(super) struct FileLists(Mutex<Vec<FileList>>);

/// The files pull request `number` of `slug` changes, as GitHub listed them when its head and
/// base commits were `at`.
struct FileList {
    slug: String,
    number: u64,
    at: [String; 2],
    changed: Arc<Changed>,
}

impl FileLists {
    /// The files pull request `number` of `slug` changes, its head and base commits being `at`:
    /// as listed before at those commits, or else listed now through `reader` and kept, as are
    /// the [`KEPT_LISTS`] latest.
    async fn get(
        &self,
        reader: &dyn Reader,
        slug: &str,
        number: u64,
        at: [String; 2],
    ) -> Result<Arc<Changed>> {
        let same = |list: &FileList| list.slug == slug && list.number == number;
        let kept = {
            let lists = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let kept = lists.iter().find(|list| same(list) && list.at == at);
            kept.map(|list| list.changed.clone())
        };
        if let Some(changed) = kept {
            return Ok(changed);
        }
        let changed = Arc::new(changed_files(reader, slug, number).await?);
        let mut lists = self.0.lock().unwrap_or_else(|e| e.into_inner());
        lists.retain(|list| !same(list));
        if lists.len() >= KEPT_LISTS {
            lists.remove(0);
        }
        lists.push(FileList {
            slug: slug.to_owned(),
            number,
            at,
            changed: changed.clone(),
        });
        Ok(changed)
    }
}

/// Page `read.page` of a file pull request `read.number` of `slug` changes, read through
/// `reader` (GET requests only): its patch, or the whole file at the pull request's head
/// commit, in pages of at most [`PAGE_CHARS`] characters, after a line saying which page it is,
/// how many there are and how to read the next; or, in mode files, of the list of the files it
/// changes, and in mode diff, of its whole diff. The pull request is read first, for its head
/// and base commits: the list of its files is read only when `lists` hasn't kept one from
/// those. Refused for a path the pull request doesn't change, before anything of a file is
/// read, saying which files it does change; for a page past the last; for the patch of a file
/// GitHub gives none for; for a file it removes, at its head; and for a binary file, whose
/// bytes aren't shown.
pub(super) async fn read_file(
    reader: &dyn Reader,
    slug: &str,
    read: &FileRead,
    lists: &FileLists,
) -> Result<String> {
    let number = read.number;
    let pull = reader
        .get(&format!("repos/{slug}/pulls/{number}"))
        .await
        .with_context(|| format!("reading pull request {slug}#{number}"))?;
    let head = pull
        .pointer("/head/sha")
        .and_then(Value::as_str)
        .filter(|sha| !sha.is_empty() && sha.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("GitHub didn't say the pull request's head commit")?;
    let base = pull.pointer("/base/sha").and_then(Value::as_str);
    let at = [head.to_owned(), base.unwrap_or_default().to_owned()];
    let changed = lists.get(reader, slug, number, at).await?;
    match read.mode {
        FileMode::Files => return listed_page(slug, number, &changed, read.page),
        FileMode::Diff => return diff_page(slug, number, &changed, read.page),
        FileMode::Patch | FileMode::Head => {}
    }
    let Some(file) = changed.files.iter().find(|file| file.path == read.path) else {
        return Err(not_changed(slug, number, &read.path, &changed));
    };
    let path = &file.path;
    let (mode, what, text) = match read.mode {
        FileMode::Patch => {
            let Some(patch) = file.patch.clone() else {
                if file.status == "removed" {
                    bail!(
                        "GitHub gives no patch for {path}, which pull request {slug}#{number} \
                         removes: it is binary or too large, and it isn't at the pull request's \
                         head, so {READ_FILE} can't read it"
                    );
                }
                bail!(
                    "GitHub gives no patch for {path}: it is binary, too large, or none of its \
                     lines changed. Read it whole at the pull request's head with {}",
                    read_call(slug, number, path, "head", None)
                );
            };
            ("patch", "its patch".to_owned(), patch)
        }
        _ => {
            if file.status == "removed" {
                bail!(
                    "pull request {slug}#{number} removes {path}, so it isn't at its head: read \
                     what it removes with {}",
                    read_call(slug, number, path, "patch", None)
                );
            }
            let endpoint = format!("repos/{slug}/contents/{}?ref={head}", url_path(path));
            let instead = match file.patch {
                Some(_) => format!(
                    "read its patch instead with {}",
                    read_call(slug, number, path, "patch", None)
                ),
                None => {
                    format!("GitHub gives no patch for it either, so {READ_FILE} can't read it")
                }
            };
            let text = head_text(&reader.get(&endpoint).await?, path, &instead)?;
            let short: String = head.chars().take(12).collect();
            let what = format!("the whole file at the pull request's head {short}");
            ("head", what, text)
        }
    };
    let pages = pages(&text, PAGE_CHARS);
    let count = pages.len();
    let page = read
        .page
        .checked_sub(1)
        .and_then(|at| pages.get(at))
        .with_context(|| {
            let s = if count == 1 { "" } else { "s" };
            format!("{path} has {count} page{s} in mode {mode}: give a page from 1 to {count}")
        })?;
    let lines = text.lines().count();
    let mut heading = format!(
        "{path} ({}, +{} -{}), which pull request {slug}#{number} changes: {what}",
        file.change(),
        file.additions,
        file.deletions
    );
    if text.is_empty() {
        heading += ", which is empty.";
    } else if count == 1 {
        let s = if lines == 1 { "" } else { "s" };
        heading += &format!(", whole: {lines} line{s}.");
    } else {
        heading += &format!(
            ", page {} of {count}: lines {}-{} of {lines}.",
            read.page, page.first, page.last
        );
        if read.page < count {
            let next = read_call(slug, number, path, mode, Some(read.page + 1));
            heading += &format!(" Read the next with {next}.");
        } else {
            heading += " It is the last page.";
        }
    }
    Ok(format!("{heading}\n\n{}", page.text))
}

/// Page `page` of the list of the files pull request `number` of `slug` changes (`changed`),
/// as `read_pull_request` lists them, a line each: after a line saying which page it is, how
/// many there are and how to read the next. Refused for a page past the last.
fn listed_page(slug: &str, number: u64, changed: &Changed, page: usize) -> Result<String> {
    let pages = list_pages(&changed.files);
    let count = pages.len();
    let shown = page
        .checked_sub(1)
        .and_then(|at| pages.get(at))
        .cloned()
        .with_context(|| {
            let s = if count == 1 { "" } else { "s" };
            format!(
                "the list of the files pull request {slug}#{number} changes has {count} page{s}: \
                 give a page from 1 to {count}"
            )
        })?;
    let total = changed.files.len();
    let mut heading = format!("The files pull request {slug}#{number} changes");
    match total {
        0 => heading += ": none.",
        _ if count == 1 => heading += &format!(", all {total}."),
        _ => {
            heading += &format!(
                ", page {page} of {count}: files {}-{} of {total}.",
                shown.start + 1,
                shown.end
            );
            if page < count {
                let next = list_call(slug, number, page + 1);
                heading += &format!(" Read the next with {next}.");
            } else {
                heading += " It is the last page.";
            }
        }
    }
    if !changed.complete {
        heading += &format!(" {}", too_many_files());
    }
    let list: String = changed.files[shown]
        .iter()
        .map(|file| format!("{}\n", file.listed()))
        .collect();
    Ok(format!("{heading}\n\n{list}"))
}

/// Page `page` of the whole diff of pull request `number` of `slug`, of the files it changes
/// (`changed`): each file's part of it, as `read_pull_request` shows them, in pages of at most
/// [`PAGE_CHARS`] characters (see [`pages`]), after a line saying which page it is, how many
/// there are, its lines, the files they are in and how to read the next. Refused for a page
/// past the last.
fn diff_page(slug: &str, number: u64, changed: &Changed, page: usize) -> Result<String> {
    let sections: Vec<String> = changed.files.iter().map(ChangedFile::section).collect();
    let whole = sections.concat();
    let pages = pages(&whole, PAGE_CHARS);
    let count = pages.len();
    let shown = page
        .checked_sub(1)
        .and_then(|at| pages.get(at))
        .with_context(|| {
            let s = if count == 1 { "" } else { "s" };
            format!(
                "the diff of pull request {slug}#{number} has {count} page{s}: give a page from \
                 1 to {count}"
            )
        })?;
    let lines = whole.lines().count();
    let mut heading = format!("The diff of pull request {slug}#{number}");
    if whole.is_empty() {
        heading += ", which changes no file.";
    } else if count == 1 {
        let s = if lines == 1 { "" } else { "s" };
        heading += &format!(", whole: {lines} line{s}.");
    } else {
        // The last line of each file's part of the diff, and the file line `line` is in.
        let ends: Vec<usize> = sections
            .iter()
            .scan(0, |end, section| {
                *end += section.lines().count();
                Some(*end)
            })
            .collect();
        let path = |line: usize| &changed.files[ends.partition_point(|&end| end < line)].path;
        let files = match (path(shown.first), path(shown.last)) {
            (first, last) if first == last => format!("in {first}"),
            (first, last) => format!("from {first} to {last}"),
        };
        heading += &format!(
            ", page {page} of {count}: lines {}-{} of {lines}, {files}.",
            shown.first, shown.last
        );
        if page < count {
            let next = diff_call(slug, number, page + 1);
            heading += &format!(" Read the next with {next}.");
        } else {
            heading += " It is the last page.";
        }
    }
    if !changed.complete {
        heading += &format!(" {}", too_many_files());
    }
    Ok(format!("{heading}\n\n{}", shown.text))
}

/// Why `path` isn't read: pull request `number` of `slug` doesn't change it. Says which files
/// it does change, or the path it renames the file to, and how to list them all when there are
/// more than a page of their list.
fn not_changed(slug: &str, number: u64, path: &str, changed: &Changed) -> anyhow::Error {
    let renamed = changed
        .files
        .iter()
        .find(|file| file.status == "renamed" && file.previous.as_deref() == Some(path));
    if let Some(renamed) = renamed {
        return anyhow!(
            "pull request {slug}#{number} renames {path} to {}: read it by that path",
            renamed.path
        );
    }
    let mut names = named(
        changed.files.iter().map(|file| file.path.as_str()),
        MAX_CHANGED_CHARS,
    );
    if list_pages(&changed.files).len() > 1 {
        names += &format!(". List them all with {}", list_call(slug, number, 1));
    }
    let listed = if changed.complete {
        ""
    } else {
        " (GitHub lists only its first 3000)"
    };
    match changed.files.len() {
        0 => anyhow!("{path} isn't a file pull request {slug}#{number} changes: it changes none"),
        1 => anyhow!(
            "{path} isn't a file pull request {slug}#{number} changes: it changes only {names}"
        ),
        n => anyhow!(
            "{path} isn't a file pull request {slug}#{number} changes: it changes these \
             {n}{listed}: {names}"
        ),
    }
}

/// The text of the file GitHub's contents API gave as `content` for `path`: refused for
/// anything but a file, one GitHub gives without its content (over 1 MB), saying what to do
/// `instead`, and a binary file, whose bytes aren't shown.
fn head_text(content: &Value, path: &str, instead: &str) -> Result<String> {
    if content.get("type").and_then(Value::as_str) != Some("file") {
        bail!("{path} isn't a file at the pull request's head");
    }
    let size = content
        .get("size")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let encoded: String = content
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if content.get("encoding").and_then(Value::as_str) != Some("base64")
        || (encoded.is_empty() && size > 0)
    {
        bail!(
            "GitHub's contents API gives a file whole up to 1 MB, and {path} has {size} bytes: \
             {instead}"
        );
    }
    let bytes = data_encoding::BASE64
        .decode(encoded.as_bytes())
        .with_context(|| format!("GitHub gave {path}'s content in a form it can't be read in"))?;
    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Ok(text),
        _ => bail!("{path} is a binary file ({size} bytes): it isn't shown"),
    }
}

/// `path` as a URL's path has it: each byte but ASCII letters, digits, `-._~` and `/`
/// percent-encoded.
fn url_path(path: &str) -> String {
    path.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{FakeRest, PULL_HEAD, files_page, late_lines};
    use super::*;
    use crate::project::tests::{peer, save_shop};
    use crate::tracker::testing::{
        connect, linked_profile, two_hosts_asked, two_hosts_gh, two_hosts_profile,
    };

    const CORP: &str = "corp.ghe.com/acme/app";
    const PUBLIC: &str = "github.com/acme/app";
    /// The four forms of issue 497 (#4430).
    const FORMS: [&str; 4] = [
        "https://corp.ghe.com/acme/app/issues/497",
        "corp.ghe.com/acme/app#497",
        "acme/app#497",
        "#497",
    ];

    /// What `read_issue` answers Lead in a session of `project` for `args`, through `gh`.
    async fn lead_reads(
        profile: &Profile,
        project: Option<&str>,
        gh: &Cli,
        args: Value,
    ) -> Result<Value> {
        let (args, issue) = issue_args(profile, project, &[], "read_issue", &args)?;
        let number = args["number"].as_u64().unwrap();
        let named = on_host(issue_repo_arg(&args)?, number).context("it names no host")?;
        assert_eq!(Some(&named), issue.as_ref());
        read_on_host(profile, gh, &named).await
    }

    /// Issue #4430: in project shop, whose acme/app is on corp.ghe.com, Lead reads issue 497
    /// there in each of its forms, with that host's account only, though the profile's own
    /// tracker is github.com/acme/app, which has an issue 497 too. The answer names the issue
    /// with its host. A form that names its host means it, whatever the project has.
    #[tokio::test]
    async fn lead_reads_each_form_of_a_projects_issue_on_its_own_host() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        let corp_only = |asked: Vec<(String, String)>| {
            let corp = ("corp.ghe.com".to_owned(), "corp-token".to_owned());
            !asked.is_empty() && asked.iter().all(|call| *call == corp)
        };
        save_shop(&profile, &[CORP], None);
        for form in FORMS {
            let read = lead_reads(&profile, Some("shop"), &gh, json!({ "issue": form }))
                .await
                .unwrap();
            assert_eq!(read["issue"], "corp.ghe.com/acme/app#497", "{form}");
            assert_eq!(read["repo"], CORP, "{form}");
            assert_eq!(read["title"], "Rotate the corp signing keys", "{form}");
            assert_eq!(read["private"], true, "{form}");
            let said = read["comments"].as_str().unwrap();
            assert!(said.contains("The corp.ghe.com comment."), "{said}");
            let naming = read["naming"].as_str().unwrap();
            assert!(naming.contains("#N is corp.ghe.com/acme/app#N"), "{naming}");
        }
        assert!(corp_only(two_hosts_asked(dir.path())));

        save_shop(&profile, &[PUBLIC], None);
        for (form, repo) in FORMS.iter().zip([CORP, CORP, PUBLIC, PUBLIC]) {
            let read = lead_reads(&profile, Some("shop"), &gh, json!({ "issue": form }))
                .await
                .unwrap();
            assert_eq!(read["issue"], format!("{repo}#497"), "{form}");
        }
        // Without a project too.
        let read = lead_reads(&profile, None, &gh, json!({ "number": 497, "repo": CORP })).await;
        assert_eq!(read.unwrap()["title"], "Rotate the corp signing keys");
    }

    /// Issue #4430: a private issue's answer says which of this agent's trackers its text may
    /// not go to; a public one's says nothing.
    #[tokio::test]
    async fn a_private_issue_says_which_trackers_its_text_stays_out_of() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &[CORP], None);
        let read = |form: &'static str| {
            let args = json!({ "issue": form });
            lead_reads(&profile, Some("shop"), &gh, args)
        };
        let private = read("#497").await.unwrap();
        let kept = private["keep_its_text_out_of"].as_array().unwrap();
        assert_eq!(kept.len(), 1, "{kept:?}");
        let kept = kept[0].as_str().unwrap();
        assert!(
            kept.starts_with("github.com/acme/app: ") && kept.contains("its text stays on its"),
            "{kept}"
        );
        let public = read("github.com/acme/app#497").await.unwrap();
        assert_eq!(public["private"], false);
        assert!(public.get("keep_its_text_out_of").is_none(), "{public}");
    }

    /// Issue #4430: when the project doesn't settle which repository an issue is in, Lead is
    /// told to ask the owner, with the references to choose from; an issue on a host with no
    /// account isn't read either. GitHub isn't asked, nor is an account's token read.
    #[test]
    fn an_issue_a_project_doesnt_settle_is_asked_about_never_guessed() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        connect(
            &profile,
            RepoRef {
                host: "corp.ghe.com".into(),
                slug: "acme/web".into(),
            },
            "alice_corp",
        );
        save_shop(&profile, &[CORP, "corp.ghe.com/acme/web"], None);
        for tool in ["read_issue", "close_issue", "run_plan_after"] {
            let key = if tool == "close_issue" {
                "number"
            } else {
                "issue"
            };
            for given in [json!("#497"), json!(497)] {
                let args = json!({ key: given });
                let err = issue_args(&profile, Some("shop"), &[], tool, &args).unwrap_err();
                let err = format!("{err:#}");
                for part in [
                    "ask them which",
                    "corp.ghe.com/acme/app#497",
                    "corp.ghe.com/acme/web#497",
                ] {
                    assert!(err.contains(part), "{tool}: {part}: {err}");
                }
                assert!(!err.contains("github.com/acme/app"), "{err}");
            }
        }

        let bare = tempfile::tempdir().unwrap();
        let profile = linked_profile(bare.path());
        save_shop(&profile, &[CORP], None);
        for form in FORMS {
            let args = json!({ "issue": form });
            let read = issue_args(&profile, Some("shop"), &[], "read_issue", &args);
            assert!(read.is_err(), "{form}");
        }
        assert!(!bare.path().join("gh.log").exists());
    }

    /// Issue #4430: a tool's issue is written as its number and `host/owner/repo`, so the
    /// request the owner approves names the very issue. Without a project it stays the
    /// tracker's or its repository's, as before. An issue named twice, differently, is refused.
    #[test]
    fn a_tools_issue_is_rewritten_to_the_repository_its_session_means() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &[CORP], None);
        let rewritten = |project, tool, args: Value| {
            issue_args(&profile, project, &[], tool, &args).map(|(args, _)| args)
        };
        let shop = Some("shop");
        let whole = json!({ "number": 497, "repo": CORP });
        for (args, tool) in [
            (json!({ "number": "#497" }), "close_issue"),
            (json!({ "number": 497, "repo": "ACME/app" }), "read_issue"),
            (json!({ "number": 497, "repo": CORP }), "close_issue"),
            (json!({ "issue": "#497", "number": 497 }), "read_issue"),
        ] {
            let got = rewritten(shop, tool, args.clone()).unwrap();
            assert_eq!(got["number"], whole["number"], "{args}");
            let repo = got["repo"].as_str().unwrap();
            assert!(repo.eq_ignore_ascii_case(CORP), "{args}: {got}");
            assert!(got.get("issue").is_none(), "{got}");
        }
        // One outside the project is on the host its plans are tracked on, as in a plan of it.
        let outside = rewritten(shop, "read_issue", json!({ "issue": "acme/lib#3" })).unwrap();
        assert_eq!(outside["repo"], "corp.ghe.com/acme/lib");
        let after = json!({ "plan": "p", "issue": FORMS[0] });
        assert_eq!(
            rewritten(shop, "run_plan_after", after).unwrap(),
            json!({ "plan": "p", "issue": 497, "repo": CORP })
        );
        // A pull request, and what names no issue, are left to the tool.
        for args in [json!({ "plan": "p", "pull_request": 12 }), json!({})] {
            let got = rewritten(shop, "run_plan_after", args.clone()).unwrap();
            assert_eq!(got, args);
        }

        let (none, read) = (None, "read_issue");
        for (args, expected) in [
            (json!({ "number": 7 }), json!({ "number": 7 })),
            (json!({ "issue": "#7" }), json!({ "number": 7 })),
            (
                json!({ "issue": "acme/web#7" }),
                json!({ "number": 7, "repo": "acme/web" }),
            ),
        ] {
            assert_eq!(rewritten(none, read, args).unwrap(), expected);
        }
        for args in [
            json!({ "issue": "#7", "number": 8 }),
            json!({ "issue": "acme/web#7", "repo": "acme/app" }),
            json!({ "issue": "corp.ghe.com/acme/app#7", "repo": PUBLIC }),
            json!({ "issue": "the login bug" }),
        ] {
            for project in [none, shop] {
                assert!(rewritten(project, read, args.clone()).is_err(), "{args}");
            }
        }
        assert!(rewritten(Some("gone"), read, json!({ "number": 7 })).is_err());
    }

    /// Issue #4430: a wait the model named in any form counts as one for the issue it may be, so
    /// the page never links another wait's start to it.
    #[test]
    fn a_wait_named_in_any_form_may_be_the_issue_it_names_only() {
        for form in FORMS {
            let args = json!({ "issue": form });
            assert!(may_be_issue(&args, CORP, 497), "{form}");
            assert!(!may_be_issue(&args, CORP, 498), "{form}");
            let named = form.contains("corp");
            assert_eq!(may_be_issue(&args, PUBLIC, 497), !named, "{form}");
        }
        let web = json!({ "issue": 497, "repo": "acme/web" });
        assert!(!may_be_issue(&web, CORP, 497));
    }

    /// Issue #4430: how an issue closed, what a number is and closing an issue go to the
    /// issue's own host, with its account: issue 497 is closed on corp.ghe.com and open on
    /// github.com.
    #[tokio::test]
    async fn an_issues_state_and_kind_and_its_closing_are_asked_of_its_own_host() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        let repos = |visibility: &str, state: &str| {
            json!({ "acme/app": {
                "visibility": visibility,
                "issues": { "497": { "title": "Rotate the keys", "state": state } },
            } })
        };
        let hosts = json!({
            "github.com": {
                "accounts": { "alice": "gh-token" },
                "repos": repos("PUBLIC", "OPEN"),
            },
            "corp.ghe.com": {
                "accounts": { "alice_corp": "corp-token" },
                "repos": repos("PRIVATE", "CLOSED"),
            },
        });
        std::fs::write(dir.path().join("hosts.json"), hosts.to_string()).unwrap();
        for (repo, state) in [
            (CORP, after::ItemState::Completed),
            (PUBLIC, after::ItemState::Open),
        ] {
            let issue = on_host(Some(repo), 497).unwrap();
            let found = state_on_host(&profile, &gh, &issue).await.unwrap();
            assert_eq!(found, (repo.to_owned(), state));
        }
        std::fs::remove_file(dir.path().join("gh.log")).unwrap();

        let corp = on_host(Some(CORP), 497).unwrap();
        let kinds = kinds_on_host(&profile, &gh, &corp.repo, &[497, 8]).await;
        assert_eq!(
            kinds.unwrap(),
            [(497, Some(after::ItemKind::Issue)), (8, None)]
        );
        let closed = corp.close_completed(&profile, &gh, "Done.").await;
        let why = format!("{:#}", closed.unwrap_err());
        assert!(why.contains("acme/app#497 is closed already"), "{why}");
        for call in two_hosts_asked(dir.path()) {
            assert_eq!(call, ("corp.ghe.com".to_owned(), "corp-token".to_owned()));
        }
    }

    /// Issue #4430: an issue a wait names as `owner/repo` is asked with the account connected to
    /// that repository, which the profile's own may not read; one connected to none is asked with
    /// the profile's.
    #[tokio::test]
    async fn an_issues_state_by_owner_and_name_is_asked_with_its_repositorys_account() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        let vault = RepoRef {
            host: "github.com".into(),
            slug: "acme/vault".into(),
        };
        crate::tracker::testing::connect(&profile, vault, "bob");
        let repo = |state: &str| {
            json!({
                "visibility": "PRIVATE",
                "issues": { "497": { "title": "Rotate the keys", "state": state } },
            })
        };
        let hosts = json!({ "github.com": {
            "accounts": { "alice": "gh-token", "bob": "bob-token" },
            "repos": { "acme/app": repo("OPEN"), "acme/vault": repo("CLOSED") },
        } });
        std::fs::write(dir.path().join("hosts.json"), hosts.to_string()).unwrap();
        for (slug, state) in [
            ("acme/vault", after::ItemState::Completed),
            ("acme/app", after::ItemState::Open),
        ] {
            let found = named_issue_state(&profile, &gh, Some(slug), 497).await;
            assert_eq!(found.unwrap(), (slug.to_owned(), state));
        }
        let tokens = two_hosts_asked(dir.path()).into_iter().map(|(_, t)| t);
        assert_eq!(tokens.collect::<Vec<_>>(), ["bob-token", "gh-token"]);
    }

    /// Issue #4430: whether a pull request merged is asked of its linked repository's own host,
    /// with the account connected to it there: acme/app#12 merged on corp.ghe.com and is open on
    /// github.com. Without an account on its host, no host is asked.
    #[tokio::test]
    async fn a_pull_requests_state_is_asked_of_its_own_host() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        let host = |login: &str, token: &str, merged: bool| {
            json!({
                "accounts": { login: token },
                "repos": { "acme/app": {
                    "visibility": "PRIVATE",
                    "issues": {},
                    "pulls": { "12": { "merged": merged } },
                } },
            })
        };
        let hosts = json!({
            "github.com": host("alice", "gh-token", false),
            "corp.ghe.com": host("alice_corp", "corp-token", true),
        });
        std::fs::write(dir.path().join("hosts.json"), hosts.to_string()).unwrap();
        let linked = |name: &str, host: &str, slug: &str| crate::github::Repo {
            name: name.to_owned(),
            slug: slug.to_owned(),
            host: host.to_owned(),
            path: dir.path().join(name),
            branch: "main".to_owned(),
        };
        crate::github::RepoStore {
            repos: vec![
                linked("app", "github.com", "acme/app"),
                linked("corp", "corp.ghe.com", "acme/app"),
                linked("web", "corp.ghe.com", "acme/web"),
            ],
        }
        .save(&profile.repos_path())
        .unwrap();

        let (merged, open) = (after::ItemState::Merged, after::ItemState::Open);
        for (folder, repo, named, state, asked) in [
            (
                "app",
                Some(CORP),
                CORP,
                merged,
                ("corp.ghe.com", "corp-token"),
            ),
            ("corp", None, CORP, merged, ("corp.ghe.com", "corp-token")),
            ("app", None, "acme/app", open, ("github.com", "gh-token")),
        ] {
            let found = pull_on_host(&profile, &gh, folder, repo, 12).await.unwrap();
            assert_eq!(found, (named.to_owned(), state), "{folder}");
            let asked = (asked.0.to_owned(), asked.1.to_owned());
            assert_eq!(two_hosts_asked(dir.path()), [asked], "{folder}");
            std::fs::remove_file(dir.path().join("gh.log")).unwrap();
        }
        assert!(pull_on_host(&profile, &gh, "web", None, 12).await.is_err());
        assert!(two_hosts_asked(dir.path()).is_empty());
    }

    /// Issue #4430: a project whose repository names no host is on the host the connected
    /// members' folders say, as the plan check has it.
    #[test]
    fn a_projects_repository_is_on_the_host_its_members_say() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &["acme/web"], None);
        let worker = peer("worker", &[("web", "corp.ghe.com/acme/web")]);
        connect(
            &profile,
            RepoRef {
                host: "corp.ghe.com".into(),
                slug: "acme/web".into(),
            },
            "alice_corp",
        );
        let args = json!({ "issue": "#497" });
        let (args, _) = issue_args(&profile, Some("shop"), &[worker], "read_issue", &args).unwrap();
        assert_eq!(args["repo"], "corp.ghe.com/acme/web");
    }

    /// A read_pull_request_file call, as the answers of [`read_file`] give it: reading `path`
    /// of acme/app's pull request #12 in `mode`, and `page` (as `, "page": 2`, or nothing).
    fn call(path: &str, mode: &str, page: &str) -> String {
        call_in(12, path, mode, page)
    }

    /// [`call`] for acme/app's pull request `number`.
    fn call_in(number: u64, path: &str, mode: &str, page: &str) -> String {
        format!(
            "read_pull_request_file {{\"repo\": \"acme/app\", \"number\": {number}, \"path\": \
             \"{path}\", \"mode\": \"{mode}\"{page}}}"
        )
    }

    /// READ-FILE-1 (#2406): a pull request whose diff is over the limit has every file it
    /// changes listed, from both pages of GitHub's files API, each with its status, additions
    /// and deletions. Its diff is its files' patches, cut at the end of a line, and its note
    /// says where: in which file, after which line of its patch, which files it leaves out, and
    /// the read_pull_request_file calls that read the rest, the next file's by its path. With
    /// less room in the answer, the diff takes no more of it than that, and a file none of
    /// whose patch fits is left out whole.
    #[tokio::test]
    async fn a_diff_over_the_limit_still_lists_every_file_and_says_where_it_was_cut() {
        let rest = FakeRest::default();
        rest.large_pull();
        let changed = changed_files(&rest, "acme/app", 12).await.unwrap();
        assert!(changed.complete);
        assert_eq!(*rest.asked.lock().unwrap(), [files_page(1), files_page(2)]);

        let shown = shown_files("acme/app", 12, &changed, usize::MAX);
        assert_eq!(shown.files.len(), 120);
        assert_eq!(
            shown.files_note.as_deref(),
            Some("It changes 120 files, all listed in files.")
        );
        assert_eq!(
            shown.files[..4],
            [
                "README.md: modified, +1 -1",
                "assets/logo.png: added, +0 -0, no patch",
                "src/big.rs: added, +1000 -0",
                "src/f000.rs: modified, +1 -1",
            ]
        );
        assert_eq!(shown.files[119], "src/late.rs: added, +2000 -0");
        let diff = shown.diff.strip_suffix(CUT_MARK).expect("the diff is cut");
        assert!(diff.chars().count() <= MAX_DIFF_CHARS);
        assert!(
            diff.starts_with(
                "diff --git a/README.md b/README.md\n--- a/README.md\n+++ b/README.md\n\
                 @@ -1 +1 @@\n-# App\n+# App, larger\ndiff --git a/assets/logo.png \
                 b/assets/logo.png\n(no patch: GitHub gives none for a binary file"
            ),
            "{diff}"
        );
        let (_, big) = diff
            .split_once("--- /dev/null\n+++ b/src/big.rs\n@@ -0,0 +1,1000 @@\n")
            .expect("the diff stops in src/big.rs");
        assert!(big.ends_with('\n'), "it is cut at the end of a line");
        let lines = big.lines().count() + 1;
        assert!(lines > 900, "{lines}");
        let total: usize = changed
            .files
            .iter()
            .map(|f| f.section().chars().count())
            .sum();
        let note = shown.note.unwrap();
        for said in [
            format!(
                "The diff below is cut after {} of its {total} characters, in src/big.rs: it \
                 shows lines 1-{lines} of that file's 1001-line patch, and leaves out the 117 \
                 files after it: src/f000.rs, src/f001.rs, ",
                diff.chars().count()
            ),
            format!(
                "src/f115.rs, src/late.rs. Read the rest of src/big.rs with {}, then the next \
                 file, src/f000.rs, with {}, and each other file it leaves out with {}, giving \
                 its path. ",
                call("src/big.rs", "patch", ", \"page\": 1"),
                call("src/f000.rs", "patch", ""),
                call("<its path>", "patch", "")
            ),
        ] {
            assert!(note.contains(&said), "{said}\n{note}");
        }

        // With less room in the answer, the diff takes no more of it, and a file none of whose
        // patch fits is left out whole.
        let before: String = changed.files[..2]
            .iter()
            .map(ChangedFile::section)
            .collect();
        let header = "diff --git a/src/big.rs b/src/big.rs\n";
        let room = json_chars(&before) + json_chars(CUT_MARK) + json_chars(header);
        let shown = shown_files("acme/app", 12, &changed, room);
        assert_eq!(shown.diff, format!("{before}{CUT_MARK}"));
        assert!(json_chars(&shown.diff) <= room);
        let note = shown.note.unwrap();
        let said = format!(
            "The diff below is cut after {} of its {total} characters, before src/big.rs: it \
             leaves out the 118 files from there on: src/big.rs, src/f000.rs, ",
            before.chars().count()
        );
        assert!(note.starts_with(&said), "{note}");
        let said = format!(
            "src/late.rs. Read src/big.rs with {}, and each other file it leaves out with {}, \
             giving its path. ",
            call("src/big.rs", "patch", ""),
            call("<its path>", "patch", "")
        );
        assert!(note.contains(&said), "{said}\n{note}");
    }

    /// READ-FILE-1 (#2406): read_pull_request_file reads a later file of that pull request a
    /// page at a time, through GET requests of its files, the pull request and the file at its
    /// head only: the file's patch, then the whole file at the pull request's head commit. Each
    /// page has at most PAGE_CHARS characters, ends at the end of a line, and says which page
    /// it is of how many, its lines, and the call that reads the next; put together they are
    /// the whole patch and the whole file. A file GitHub gives no patch for is read at the
    /// head instead, where a binary file isn't shown, and a page past the last is refused.
    #[tokio::test]
    async fn a_later_files_patch_and_its_whole_content_at_the_head_are_read_a_page_at_a_time() {
        let rest = FakeRest::default();
        rest.large_pull();
        let lists = FileLists::default();
        let read = |path: &str, mode: FileMode, page: usize| FileRead {
            number: 12,
            path: path.to_owned(),
            mode,
            page,
        };
        let changes = "src/late.rs (added, +2000 -0), which pull request acme/app#12 changes";
        let late = late_lines();

        let mut patch = String::new();
        for (page, said) in [
            (
                1,
                format!(
                    "its patch, page 1 of 3: lines 1-976 of 2001. Read the next with {}.",
                    call("src/late.rs", "patch", ", \"page\": 2")
                ),
            ),
            (
                2,
                format!(
                    "its patch, page 2 of 3: lines 977-1951 of 2001. Read the next with {}.",
                    call("src/late.rs", "patch", ", \"page\": 3")
                ),
            ),
            (
                3,
                "its patch, page 3 of 3: lines 1952-2001 of 2001. It is the last page.".to_owned(),
            ),
        ] {
            let read = read("src/late.rs", FileMode::Patch, page);
            let text = read_file(&rest, "acme/app", &read, &lists).await.unwrap();
            let (heading, text) = text.split_once("\n\n").unwrap();
            assert_eq!(heading, format!("{changes}: {said}"));
            assert!(text.chars().count() <= PAGE_CHARS);
            patch.push_str(text);
        }
        let added: Vec<String> = late.iter().map(|line| format!("+{line}")).collect();
        assert_eq!(patch, format!("@@ -0,0 +1,2000 @@\n{}", added.join("\n")));

        let mut whole = String::new();
        let at = "the whole file at the pull request's head 0123456789ab";
        for (page, said) in [
            (
                1,
                format!(
                    "{at}, page 1 of 2: lines 1-1000 of 2000. Read the next with {}.",
                    call("src/late.rs", "head", ", \"page\": 2")
                ),
            ),
            (
                2,
                format!("{at}, page 2 of 2: lines 1001-2000 of 2000. It is the last page."),
            ),
        ] {
            let read = read("src/late.rs", FileMode::Head, page);
            let text = read_file(&rest, "acme/app", &read, &lists).await.unwrap();
            let (heading, text) = text.split_once("\n\n").unwrap();
            assert_eq!(heading, format!("{changes}: {said}"));
            assert!(text.chars().count() <= PAGE_CHARS);
            whole.push_str(text);
        }
        let file: String = late.iter().map(|line| format!("{line}\n")).collect();
        assert_eq!(whole, file);

        for (path, mode, page, why) in [
            (
                "assets/logo.png",
                FileMode::Patch,
                1,
                format!(
                    "GitHub gives no patch for assets/logo.png: it is binary, too large, or none \
                     of its lines changed. Read it whole at the pull request's head with {}",
                    call("assets/logo.png", "head", "")
                ),
            ),
            (
                "assets/logo.png",
                FileMode::Head,
                1,
                "assets/logo.png is a binary file (8 bytes): it isn't shown".to_owned(),
            ),
            (
                "src/late.rs",
                FileMode::Patch,
                4,
                "src/late.rs has 3 pages in mode patch: give a page from 1 to 3".to_owned(),
            ),
        ] {
            let read = read(path, mode, page);
            let error = read_file(&rest, "acme/app", &read, &lists)
                .await
                .unwrap_err();
            assert_eq!(format!("{error:#}"), why);
        }
        let head = format!("?ref={PULL_HEAD}");
        for asked in rest.asked.lock().unwrap().iter() {
            assert!(
                asked.starts_with("repos/acme/app/pulls/12/files?per_page=100&page=")
                    || asked == "repos/acme/app/pulls/12"
                    || (asked.starts_with("repos/acme/app/contents/") && asked.ends_with(&head)),
                "{asked}"
            );
        }
    }

    /// Answers GitHub's files API for acme/app's pull request `number`, which changes `files`:
    /// a hundred a page, as [`changed_files`] reads them; and the pull request, at head
    /// [`PULL_HEAD`].
    fn answer_files(rest: &FakeRest, number: u64, files: &[Value]) {
        let page =
            |page: usize| format!("repos/acme/app/pulls/{number}/files?per_page=100&page={page}");
        let mut answers = rest.answers.lock().unwrap();
        for (at, listed) in files.chunks(FILES_PER_PAGE).enumerate() {
            answers.insert(page(at + 1), json!(listed));
        }
        answers
            .entry(page(files.len() / FILES_PER_PAGE + 1))
            .or_insert_with(|| json!([]));
        let pull = json!({ "number": number, "head": { "sha": PULL_HEAD } });
        answers.insert(format!("repos/acme/app/pulls/{number}"), pull);
    }

    /// READ-FILE-3 (#2406): a pull request that changes more files than a page of their list
    /// holds has read_pull_request show the first page, saying how many files it changes and
    /// the read_pull_request_file call that lists the others, so a long list can't fill its
    /// answer. Mode files lists them a page at a time, each saying which files it has and the
    /// call that reads the next: put together, the pages are every file once, in order, and a
    /// page past the last is refused. A path it doesn't change is refused, saying how to list
    /// them all.
    #[tokio::test]
    async fn a_long_list_of_files_shows_its_first_page_and_lists_the_rest_a_page_at_a_time() {
        let rest = FakeRest::default();
        let lists = FileLists::default();
        let path = |n: usize| format!("src/components/module_{n:04}/a_rather_long_file_name.rs");
        let files: Vec<Value> = (0..1000)
            .map(|n| {
                json!({
                    "filename": path(n),
                    "status": "modified",
                    "additions": 1,
                    "deletions": 1,
                    "patch": "@@ -1 +1 @@\n-old\n+new",
                })
            })
            .collect();
        answer_files(&rest, 13, &files);
        let changed = changed_files(&rest, "acme/app", 13).await.unwrap();
        assert_eq!(changed.files.len(), 1000);
        let listed = |n: usize| format!("{}: modified, +1 -1", path(n));
        let list = |page: usize| {
            format!(
                "read_pull_request_file {{\"repo\": \"acme/app\", \"number\": 13, \"mode\": \
                 \"files\", \"page\": {page}}}"
            )
        };

        // All 1000 would take more than a tool's result: read_pull_request lists the first 281.
        let shown = shown_files("acme/app", 13, &changed, usize::MAX);
        assert_eq!(shown.files, (0..281).map(listed).collect::<Vec<_>>());
        let json = serde_json::to_string_pretty(&shown.files).unwrap();
        assert!(
            json.chars().count() < tools::MAX_TOOL_TEXT / 2,
            "{}",
            json.len()
        );
        assert_eq!(
            shown.files_note.unwrap(),
            format!(
                "It changes 1000 files: files lists the first 281 (page 1 of 4 of their list). \
                 List the others with {}, a page at a time.",
                list(2)
            )
        );

        let read = |page: usize| FileRead {
            number: 13,
            path: String::new(),
            mode: FileMode::Files,
            page,
        };
        let mut all = Vec::new();
        for (page, said) in [
            (
                1,
                format!(
                    "1 of 4: files 1-281 of 1000. Read the next with {}.",
                    list(2)
                ),
            ),
            (
                2,
                format!(
                    "2 of 4: files 282-562 of 1000. Read the next with {}.",
                    list(3)
                ),
            ),
            (
                3,
                format!(
                    "3 of 4: files 563-843 of 1000. Read the next with {}.",
                    list(4)
                ),
            ),
            (
                4,
                "4 of 4: files 844-1000 of 1000. It is the last page.".to_owned(),
            ),
        ] {
            let text = read_file(&rest, "acme/app", &read(page), &lists)
                .await
                .unwrap();
            let (heading, files) = text.split_once("\n\n").unwrap();
            assert_eq!(
                heading,
                format!("The files pull request acme/app#13 changes, page {said}")
            );
            all.extend(files.lines().map(str::to_owned));
        }
        assert_eq!(all, (0..1000).map(listed).collect::<Vec<_>>());
        let error = read_file(&rest, "acme/app", &read(5), &lists)
            .await
            .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "the list of the files pull request acme/app#13 changes has 4 pages: give a page \
             from 1 to 4"
        );

        let other = FileRead {
            path: "src/main.rs".to_owned(),
            mode: FileMode::Head,
            ..read(1)
        };
        let error = format!(
            "{:#}",
            read_file(&rest, "acme/app", &other, &lists)
                .await
                .unwrap_err()
        );
        assert!(
            error.starts_with(
                "src/main.rs isn't a file pull request acme/app#13 changes: it changes these \
                 1000: src/components/module_0000/a_rather_long_file_name.rs, "
            ),
            "{error}"
        );
        let more = format!(" and 637 more. List them all with {}", list(1));
        assert!(error.ends_with(&more), "{error}");
    }

    /// READ-FILE-4 (#2406): a removed file, renamed ones and files GitHub gives no patch for
    /// are listed and diffed as git shows them, and read_pull_request_file reads each as it
    /// can: a removed file's patch but not its head, a renamed file by its new path (its old
    /// path is refused, naming the new), and a file without a patch whole at the head. A file
    /// neither mode reads (removed, or over 1 MB, without a patch) is refused saying so, not
    /// sent to the other mode.
    #[tokio::test]
    async fn removed_renamed_and_patchless_files_are_listed_and_read_without_a_dead_end() {
        let rest = FakeRest::default();
        let lists = FileLists::default();
        let file = |path: &str, status: &str, lines: (u64, u64)| {
            json!({
                "filename": path,
                "status": status,
                "additions": lines.0,
                "deletions": lines.1,
            })
        };
        let mut files = vec![
            file("docs/old.md", "removed", (0, 3)),
            file("assets/old.bin", "removed", (0, 0)),
            file("src/new_name.rs", "renamed", (0, 0)),
            file("src/moved.rs", "renamed", (1, 1)),
            file("data/big.csv", "modified", (3000, 10)),
            file("data/huge.json", "modified", (50000, 40000)),
        ];
        files[0]["patch"] = json!("@@ -1,3 +0,0 @@\n-a\n-b\n-c");
        files[2]["previous_filename"] = json!("src/old_name.rs");
        files[3]["previous_filename"] = json!("src/before.rs");
        files[3]["patch"] = json!("@@ -1 +1 @@\n-x\n+y");
        answer_files(&rest, 14, &files);
        {
            let mut answers = rest.answers.lock().unwrap();
            let pull = json!({ "number": 14, "head": { "sha": PULL_HEAD } });
            answers.insert("repos/acme/app/pulls/14".to_owned(), pull);
            let at = |path: &str| format!("repos/acme/app/contents/{path}?ref={PULL_HEAD}");
            let content = |text: &str| {
                json!({
                    "type": "file",
                    "size": text.len(),
                    "encoding": "base64",
                    "content": data_encoding::BASE64.encode(text.as_bytes()),
                })
            };
            answers.insert(at("src/new_name.rs"), content("fn renamed() {}\n"));
            answers.insert(at("data/big.csv"), content("id,name\n1,a\n"));
            // GitHub's contents API gives a file of 1 to 100 MB without its content.
            let huge =
                json!({ "type": "file", "size": 2_000_000, "encoding": "none", "content": "" });
            answers.insert(at("data/huge.json"), huge);
        }

        let changed = changed_files(&rest, "acme/app", 14).await.unwrap();
        let shown = shown_files("acme/app", 14, &changed, usize::MAX);
        assert_eq!(
            shown.files,
            [
                "docs/old.md: removed, +0 -3",
                "assets/old.bin: removed, +0 -0, no patch",
                "src/new_name.rs: renamed from src/old_name.rs, +0 -0, no patch",
                "src/moved.rs: renamed from src/before.rs, +1 -1",
                "data/big.csv: modified, +3000 -10, no patch",
                "data/huge.json: modified, +50000 -40000, no patch",
            ]
        );
        let none = "no patch: GitHub gives none for a binary file, one too large, or one whose \
                    lines didn't change";
        let head = "read_pull_request_file with mode head reads it whole at the head";
        assert_eq!(
            shown.diff,
            format!(
                "diff --git a/docs/old.md b/docs/old.md\n--- a/docs/old.md\n+++ /dev/null\n\
                 @@ -1,3 +0,0 @@\n-a\n-b\n-c\n\
                 diff --git a/assets/old.bin b/assets/old.bin\n({none})\n\
                 diff --git a/src/old_name.rs b/src/new_name.rs\n\
                 (renamed from src/old_name.rs, no line changed)\n\
                 diff --git a/src/before.rs b/src/moved.rs\n--- a/src/before.rs\n\
                 +++ b/src/moved.rs\n@@ -1 +1 @@\n-x\n+y\n\
                 diff --git a/data/big.csv b/data/big.csv\n({none}; {head})\n\
                 diff --git a/data/huge.json b/data/huge.json\n({none}; {head})\n"
            )
        );

        let read = |path: &str, mode: FileMode| FileRead {
            number: 14,
            path: path.to_owned(),
            mode,
            page: 1,
        };
        let changes = |what: &str| format!("{what}, which pull request acme/app#14 changes");
        let at = "the whole file at the pull request's head 0123456789ab";
        for (path, mode, said) in [
            (
                "docs/old.md",
                FileMode::Patch,
                format!(
                    "{}: its patch, whole: 4 lines.\n\n@@ -1,3 +0,0 @@\n-a\n-b\n-c",
                    changes("docs/old.md (removed, +0 -3)")
                ),
            ),
            (
                "src/new_name.rs",
                FileMode::Head,
                format!(
                    "{}: {at}, whole: 1 line.\n\nfn renamed() {{}}\n",
                    changes("src/new_name.rs (renamed from src/old_name.rs, +0 -0)")
                ),
            ),
            (
                "data/big.csv",
                FileMode::Head,
                format!(
                    "{}: {at}, whole: 2 lines.\n\nid,name\n1,a\n",
                    changes("data/big.csv (modified, +3000 -10)")
                ),
            ),
        ] {
            let text = read_file(&rest, "acme/app", &read(path, mode), &lists)
                .await
                .unwrap();
            assert_eq!(text, said);
        }
        for (path, mode, why) in [
            (
                "docs/old.md",
                FileMode::Head,
                format!(
                    "pull request acme/app#14 removes docs/old.md, so it isn't at its head: read \
                     what it removes with {}",
                    call_in(14, "docs/old.md", "patch", "")
                ),
            ),
            (
                "assets/old.bin",
                FileMode::Patch,
                "GitHub gives no patch for assets/old.bin, which pull request acme/app#14 \
                 removes: it is binary or too large, and it isn't at the pull request's head, \
                 so read_pull_request_file can't read it"
                    .to_owned(),
            ),
            (
                "src/old_name.rs",
                FileMode::Head,
                "pull request acme/app#14 renames src/old_name.rs to src/new_name.rs: read it by \
                 that path"
                    .to_owned(),
            ),
            (
                "data/big.csv",
                FileMode::Patch,
                format!(
                    "GitHub gives no patch for data/big.csv: it is binary, too large, or none of \
                     its lines changed. Read it whole at the pull request's head with {}",
                    call_in(14, "data/big.csv", "head", "")
                ),
            ),
            (
                "data/huge.json",
                FileMode::Head,
                "GitHub's contents API gives a file whole up to 1 MB, and data/huge.json has \
                 2000000 bytes: GitHub gives no patch for it either, so read_pull_request_file \
                 can't read it"
                    .to_owned(),
            ),
        ] {
            let error = read_file(&rest, "acme/app", &read(path, mode), &lists)
                .await
                .unwrap_err();
            assert_eq!(format!("{error:#}"), why);
        }
    }

    /// READ-FILE-1 (#2406): read_pull_request's answer, with a long body and a long log of a
    /// failed check, fits a tool's result whole as the lead tools give it (pretty JSON, secrets
    /// redacted). diff_note, files_note and files come before the body, checks, threads and
    /// diff, every file is listed, and the diff, cut to the room the rest of the answer leaves,
    /// ends where diff_note says: after as many characters as it counts, at the line of
    /// src/big.rs's patch it names, and the call it gives reads on from the next.
    #[tokio::test]
    async fn read_pull_requests_answer_fits_a_tools_result_and_its_diff_ends_where_its_note_says() {
        let rest = FakeRest::default();
        rest.large_pull();
        let pull = json!({
            "title": "Export orders as CSV",
            "url": "https://github.com/acme/app/pull/12",
            "state": "OPEN",
            "body": "A \"long\" body, with quotes.\n".repeat(1_000),
            "headRefName": "csv",
            "headRefOid": PULL_HEAD,
            "baseRefName": "main",
            "author": { "login": "octo" },
        });
        let log = "error[E0308]: mismatched types at \"src/big.rs\":12\n".repeat(400);
        let read = PullRead {
            slug: "acme/app",
            number: 12,
            pull: &pull,
            checks: json!([{ "name": "test", "conclusion": "failure" }]),
            failed: Some(json!({ "name": "test", "log_tail": log })),
            threads: json!([]),
            notes: Vec::new(),
        };
        let answer = pull_answer(&rest, read).await.unwrap();
        let text = crate::redact::redact(&serde_json::to_string_pretty(&answer).unwrap()).0;
        let length = text.chars().count();
        assert!(length <= tools::MAX_TOOL_TEXT, "{length}");
        let at = |key: &str| {
            text.find(&format!("\n  \"{key}\": "))
                .unwrap_or_else(|| panic!("{key} isn't in {text}"))
        };
        let order = [
            "diff_note",
            "files_note",
            "files",
            "body",
            "checks",
            "failed_check",
            "review_threads",
            "diff",
        ];
        for pair in order.windows(2) {
            assert!(at(pair[0]) < at(pair[1]), "{pair:?}");
        }
        assert_eq!(answer["files"].as_array().unwrap().len(), 120);
        assert_eq!(
            answer["files_note"],
            "It changes 120 files, all listed in files."
        );

        // The body and the log leave the diff less room than its 40,000 characters.
        let diff = answer["diff"].as_str().unwrap();
        let diff = diff.strip_suffix(CUT_MARK).expect("the diff is cut");
        let chars = diff.chars().count();
        assert!(chars < 30_000, "{chars}");
        let note = answer["diff_note"].as_str().unwrap();
        let said = format!("The diff below is cut after {chars} of its ");
        assert!(note.starts_with(&said), "{note}");
        let (_, shown) = note
            .split_once(", in src/big.rs: it shows lines 1-")
            .unwrap_or_else(|| panic!("{note}"));
        let (shown, _) = shown.split_once(" of that file's 1001-line patch").unwrap();
        let shown: usize = shown.parse().unwrap();
        let changed = changed_files(&rest, "acme/app", 12).await.unwrap();
        assert_eq!(changed.files[2].path, "src/big.rs");
        let big = changed.files[2].patch.as_deref().unwrap();
        assert_eq!(diff.lines().last(), big.lines().nth(shown - 1));
        let rest_of_big = call("src/big.rs", "patch", ", \"page\": 1");
        let said = format!("Read the rest of src/big.rs with {rest_of_big}");
        assert!(note.contains(&said), "{note}");
        let read = FileRead {
            number: 12,
            path: "src/big.rs".to_owned(),
            mode: FileMode::Patch,
            page: 1,
        };
        let page = read_file(&rest, "acme/app", &read, &FileLists::default())
            .await
            .unwrap();
        let next = big.lines().nth(shown).unwrap();
        assert!(page.contains(&format!("\n{next}\n")), "{next}");
    }

    /// The JSON arguments of the [`READ_FILE`] call `text` gives right after `after`, as a model
    /// reads them off it.
    fn call_after(text: &str, after: &str) -> Value {
        let (_, call) = text
            .split_once(&format!("{after}{READ_FILE} "))
            .unwrap_or_else(|| panic!("{after:?} isn't in {text}"));
        let mut values = serde_json::Deserializer::from_str(call).into_iter::<Value>();
        values.next().unwrap().unwrap()
    }

    /// READ-FILE-5 (#2406): a pull request of 30 files with some 535 KB of patches, shaped as
    /// #2399 (26 patches of a page or less, 3 of two pages, and a file GitHub gives no patch
    /// for, of 4 pages at the head), is read whole within a turn's 30 tool calls:
    /// read_pull_request, then the rest of its diff a page at a time (mode diff) from the
    /// read_pull_request_file call its diff_note gives, each page giving the call that reads
    /// the next, then the file without a patch whole at the head, and a review. Each page of
    /// the diff has at most PAGE_CHARS characters, ends at the end of a line and says which page
    /// it is of how many, its lines and the files they are in; with the diff read_pull_request
    /// showed, the pages are the whole diff. A page past the last is refused.
    #[tokio::test]
    async fn a_pull_request_of_many_files_is_read_whole_within_a_turns_tool_calls() {
        let rest = FakeRest::default();
        let path = |n: usize| format!("src/m{n:02}.rs");
        let lines = |path: &str, count: usize| -> Vec<String> {
            (1..=count)
                .map(|n| format!("{:<59}", format!("{path} line {n}")))
                .collect()
        };
        let files: Vec<Value> = (0..30)
            .map(|n| {
                let count = match n {
                    5 | 14 | 22 => 1_100,
                    9 => 2_400,
                    _ => 210,
                };
                let mut file = json!({
                    "filename": path(n),
                    "status": "added",
                    "additions": count,
                    "deletions": 0,
                });
                if n != 9 {
                    let added: Vec<String> = lines(&path(n), count)
                        .iter()
                        .map(|line| format!("+{line}"))
                        .collect();
                    let patch = format!("@@ -0,0 +1,{count} @@\n{}", added.join("\n"));
                    file["patch"] = json!(patch);
                }
                file
            })
            .collect();
        answer_files(&rest, 15, &files);
        let head: String = lines(&path(9), 2_400)
            .iter()
            .map(|line| format!("{line}\n"))
            .collect();
        rest.answers.lock().unwrap().insert(
            format!("repos/acme/app/contents/src/m09.rs?ref={PULL_HEAD}"),
            json!({
                "type": "file",
                "size": head.len(),
                "encoding": "base64",
                "content": data_encoding::BASE64.encode(head.as_bytes()),
            }),
        );
        let changed = changed_files(&rest, "acme/app", 15).await.unwrap();
        let patches: usize = changed
            .files
            .iter()
            .filter_map(|file| file.patch.as_ref())
            .map(|patch| patch.chars().count())
            .sum();
        assert!((530_000..540_000).contains(&patches), "{patches}");
        let whole: String = changed.files.iter().map(ChangedFile::section).collect();

        // read_pull_request: its diff is cut, and its diff_note gives the call that reads on.
        let pull = json!({ "title": "Work folders", "state": "OPEN", "headRefOid": PULL_HEAD });
        let read = PullRead {
            slug: "acme/app",
            number: 15,
            pull: &pull,
            checks: json!([]),
            failed: None,
            threads: json!([]),
            notes: Vec::new(),
        };
        let answer = pull_answer(&rest, read).await.unwrap();
        let mut calls = 1;
        let shown = answer["diff"].as_str().unwrap();
        let shown = shown.strip_suffix(CUT_MARK).expect("the diff is cut");
        let note = answer["diff_note"].as_str().unwrap();
        let mut next = Some(call_after(note, "read it a page at a time with "));

        // The rest of the diff, a page at a time, each giving the call that reads the next.
        let lists = FileLists::default();
        let (mut read_on, mut headings) = (String::new(), Vec::new());
        while let Some(args) = next.take() {
            let read = FileRead::parse(&args).unwrap();
            assert_eq!(args["repo"], "acme/app");
            assert_eq!((read.number, read.mode), (15, FileMode::Diff));
            let text = read_file(&rest, "acme/app", &read, &lists).await.unwrap();
            calls += 1;
            let (heading, page) = text.split_once("\n\n").unwrap();
            assert!(page.chars().count() <= PAGE_CHARS, "{heading}");
            assert!(page.ends_with('\n'), "{heading}");
            if !heading.ends_with(" It is the last page.") {
                next = Some(call_after(heading, "Read the next with "));
            }
            read_on.push_str(page);
            headings.push(heading.to_owned());
        }
        // With the diff read_pull_request showed, they are the whole diff.
        let from = whole.len() - read_on.len();
        assert_eq!(whole[from..], read_on);
        assert!(whole.starts_with(shown) && shown.len() >= from);
        let first = format!(
            "The diff of pull request acme/app#15, page 2 of 14: lines 667-1326 of 8878, from \
             src/m03.rs to src/m05.rs. Read the next with {}.",
            diff_call("acme/app", 15, 3)
        );
        assert_eq!(*headings.first().unwrap(), first);
        assert_eq!(
            headings.last().unwrap(),
            "The diff of pull request acme/app#15, page 14 of 14: lines 8589-8878 of 8878, from \
             src/m28.rs to src/m29.rs. It is the last page."
        );
        assert_eq!(headings.len(), 13);

        // The file GitHub gives no patch for, whole at the head, a page at a time.
        let mut file = String::new();
        for page in 1.. {
            let read = FileRead {
                number: 15,
                path: path(9),
                mode: FileMode::Head,
                page,
            };
            let text = read_file(&rest, "acme/app", &read, &lists).await.unwrap();
            calls += 1;
            let (heading, text) = text.split_once("\n\n").unwrap();
            file.push_str(text);
            if heading.ends_with(" It is the last page.") {
                break;
            }
        }
        assert_eq!(file, head);
        // And a review: 19 calls in all, of the turn's 30.
        calls += 1;
        assert_eq!(calls, 1 + 13 + 4 + 1);

        let past = FileRead {
            number: 15,
            path: String::new(),
            mode: FileMode::Diff,
            page: 15,
        };
        let error = read_file(&rest, "acme/app", &past, &lists)
            .await
            .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "the diff of pull request acme/app#15 has 14 pages: give a page from 1 to 14"
        );
    }

    /// READ-FILE-6 (#2406): read_pull_request_file lists the files a pull request changes once
    /// while its head and base commits stay where they are: each later call of the turn reads
    /// only the pull request, to see that they do. Its files are listed again once its head
    /// moves, and once its base does.
    #[tokio::test]
    async fn a_pull_requests_files_are_listed_again_only_once_its_head_or_base_moves() {
        let rest = FakeRest::default();
        rest.large_pull();
        let lists = FileLists::default();
        let asked = || std::mem::take(&mut *rest.asked.lock().unwrap());
        let read = |mode: FileMode, page: usize| FileRead {
            number: 12,
            path: "src/late.rs".to_owned(),
            mode,
            page,
        };
        for (mode, page) in [
            (FileMode::Patch, 1),
            (FileMode::Patch, 2),
            (FileMode::Head, 1),
            (FileMode::Diff, 1),
            (FileMode::Files, 1),
        ] {
            read_file(&rest, "acme/app", &read(mode, page), &lists)
                .await
                .unwrap();
        }
        let pull = "repos/acme/app/pulls/12".to_owned();
        let at_head = format!("repos/acme/app/contents/src/late.rs?ref={PULL_HEAD}");
        assert_eq!(
            asked(),
            [
                pull.clone(),
                files_page(1),
                files_page(2),
                pull.clone(),
                pull.clone(),
                at_head,
                pull.clone(),
                pull.clone(),
            ]
        );

        // A push moves its head, and adds a file.
        let moved = "fedcba9876543210fedcba9876543210fedcba98";
        {
            let mut answers = rest.answers.lock().unwrap();
            answers.insert(pull.clone(), json!({ "head": { "sha": moved } }));
            let mut second = answers[&files_page(2)].as_array().unwrap().clone();
            second.push(json!({
                "filename": "src/later.rs",
                "status": "added",
                "additions": 1,
                "deletions": 0,
                "patch": "@@ -0,0 +1 @@\n+later",
            }));
            answers.insert(files_page(2), json!(second));
        }
        let files = read(FileMode::Files, 1);
        let text = read_file(&rest, "acme/app", &files, &lists).await.unwrap();
        let said = "The files pull request acme/app#12 changes, all 121.\n";
        assert!(text.starts_with(said), "{text}");
        assert_eq!(asked(), [pull.clone(), files_page(1), files_page(2)]);
        read_file(&rest, "acme/app", &files, &lists).await.unwrap();
        assert_eq!(asked(), std::slice::from_ref(&pull));

        // Its base moves: it is based on another branch now.
        let base = json!({ "head": { "sha": moved }, "base": { "sha": PULL_HEAD } });
        rest.answers.lock().unwrap().insert(pull.clone(), base);
        read_file(&rest, "acme/app", &files, &lists).await.unwrap();
        assert_eq!(asked(), [pull, files_page(1), files_page(2)]);
    }
}
