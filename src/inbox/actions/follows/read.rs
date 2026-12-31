//! Reading what a follow follows (#2188), with the account its host needs: a pull request, an
//! issue or a work item with its repository's account, checked as an action checks it (see
//! [`Repository::reached`]), through gh on GitHub and az on Azure DevOps; a mail or Teams
//! thread through Work IQ with the owner's sign-in, as the Inbox's calls (purpose `inbox`), each
//! call on the handler's daily Work IQ budget and the stand-in's (see [`Meter`]).
//!
//! A look reads facts (see [`Seen`]): a pull request's state, head and base, whether it is a
//! draft, approved or has changes requested, the reviews others submitted, how many comments
//! its threads have, whether it conflicts and how its head's checks went; an issue's state and
//! why it closed; a work item's state and its category; whether the owner answered a mail
//! thread and how many replies others wrote; in a Teams thread, how many replies people of the
//! organization wrote, and whether the owner did. A fact its host can't tell now (GitHub
//! computes whether a pull request conflicts on its own time) is left out, so the last one read
//! stands. The messages that came new in a thread from people of the organization reach the
//! model only as data, in envelopes, and are never kept (see [`News`]).
//!
//! A follow-through of the assigned-work handler (#2193) reads its issue's or work item's state
//! and, once it found it, its plan's pull request (see [`through`]).

use std::collections::BTreeMap;

use serde_json::Value;

use super::{Seen, Thing, Through};
use crate::inbox::actions::act::{Repository, mail_id_ok};
use crate::inbox::sources::{self, Meter, Stop, mail};
use crate::inbox::{cut, redacted};
use crate::profile::Profile;
use crate::repo_account::{Cli, CredentialStore, percent_encode};
use crate::standin::chats::{self, ME, time_of, values};
use crate::standin::{audience, channels, stand_in_label};
use crate::workiq::changes::html_text;
use crate::workiq::client::Client;

/// The most new messages of a thread one look gives the model.
pub const MAX_NEWS: usize = 5;
/// The most of a new message's text the model gets, in characters.
const MAX_NEWS_CHARS: usize = 1000;
/// The most of a fact kept, in characters.
const MAX_FACT_CHARS: usize = 100;
/// The longest ID of a chat, channel, team, message or conversation used in a path.
const MAX_ID_CHARS: usize = 1000;

/// What reads what a follow follows.
pub(super) struct Reading<'a> {
    pub profile: &'a Profile,
    pub gh: &'a Cli,
    pub az: &'a Cli,
    pub store: &'a dyn CredentialStore,
    /// Work IQ, with the owner's sign-in, when Proofkin could connect.
    pub client: Option<&'a Client>,
}

/// A message that came new in a mail or Teams thread, from someone of the owner's
/// organization: for the model, as data, never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct News {
    /// Who wrote it, as their host names them.
    pub from: String,
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// Its text, cut, secrets redacted.
    pub text: String,
}

/// What a look read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Read {
    /// The facts it read, each by its name.
    pub facts: BTreeMap<String, String>,
    /// What came new in a thread since the last look that counted.
    pub news: Vec<News>,
    /// The owner's Teams user ID, when the look read it.
    pub me: Option<String>,
    /// A mail's conversation, when the look read it.
    pub conversation: Option<String>,
    /// A follow-through's pull request, once the look found it (see [`through`]).
    pub pull: Option<u64>,
}

/// Why a look didn't read what it follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Missed {
    /// The handler's daily budget is spent, as it says: it looks again tomorrow.
    Budget(String),
    /// It failed, as it says; `workiq` when Work IQ did.
    Failed { why: String, workiq: bool },
}

impl From<Stop> for Missed {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Budget(why) => Self::Budget(why),
            Stop::Failed { why, .. } => Self::Failed { why, workiq: true },
        }
    }
}

/// A failure of a repository's host, as it says.
fn failed(why: String) -> Missed {
    Missed::Failed { why, workiq: false }
}

/// Reads `thing` with `reading` (see the module's documentation): what came new in a thread
/// since `after` (seconds since the Unix epoch), with the owner's Teams user ID `me` once known,
/// each Work IQ call taken from `meter`.
pub(super) async fn read(
    reading: &Reading<'_>,
    thing: &Thing,
    me: Option<&str>,
    after: u64,
    meter: &mut Meter<'_>,
) -> Result<Read, Missed> {
    match thing {
        Thing::PullRequest { repo, number } => {
            let repository = reached(reading, repo).await?;
            let facts = if repository.on_github() {
                github_pull(&repository, *number).await
            } else {
                azure_pull(&repository, *number).await
            };
            Ok(Read {
                facts: facts.map_err(failed)?,
                ..Read::default()
            })
        }
        Thing::Issue { repo, number } => {
            let repository = reached(reading, repo).await?;
            let facts = issue(&repository, *number).await.map_err(failed)?;
            Ok(Read {
                facts,
                ..Read::default()
            })
        }
        Thing::WorkItem { repo, id } => {
            let repository = reached(reading, repo).await?;
            let facts = work_item(&repository, *id).await.map_err(failed)?;
            Ok(Read {
                facts,
                ..Read::default()
            })
        }
        Thing::Mail {
            id,
            at,
            conversation,
        } => {
            let client = workiq(reading)?;
            let thread = MailThread {
                id,
                at: *at,
                conversation: conversation.as_deref(),
            };
            mail_thread(reading.profile, client, meter, &thread, after).await
        }
        Thing::Teams {
            place,
            message,
            team,
            at,
        } => {
            let client = workiq(reading)?;
            let thread = TeamsThread {
                place,
                message,
                team: team.as_deref(),
                at: *at,
            };
            teams_thread(reading.profile, client, meter, &thread, me, after).await
        }
    }
}

/// Work IQ, or why a thread can't be read without it.
fn workiq<'a>(reading: &Reading<'a>) -> Result<&'a Client, Missed> {
    reading.client.ok_or_else(|| Missed::Failed {
        why: "Proofkin couldn't connect to Work IQ to read the thread".to_owned(),
        workiq: true,
    })
}

/// The connected repository `repo` with its account, checked now.
async fn reached(reading: &Reading<'_>, repo: &str) -> Result<Repository, Missed> {
    Repository::reached(reading.profile, reading.gh, reading.az, reading.store, repo)
        .await
        .map_err(failed)
}

/// Keeps the fact `name` when it is known: one line, cut.
fn put(facts: &mut BTreeMap<String, String>, name: &str, value: Option<&str>) {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return;
    };
    let line: Vec<&str> = value.split_whitespace().collect();
    facts.insert(name.to_owned(), cut(&line.join(" "), MAX_FACT_CHARS));
}

fn yes(yes: bool) -> Option<&'static str> {
    Some(if yes { "yes" } else { "no" })
}

/// Whether `commit` is a commit's ID, as its host gives it.
fn commit_ok(commit: &str) -> bool {
    (4..=64).contains(&commit.len()) && commit.chars().all(|c| c.is_ascii_hexdigit())
}

/// The facts of pull request `number` of `repository` on GitHub: its state, its head and
/// base, whether it is a draft, its reviews (approved, changes requested, and how many others
/// submitted), whether it conflicts, and how its head's check suites went.
async fn github_pull(
    repository: &Repository,
    number: u64,
) -> Result<BTreeMap<String, String>, String> {
    let slug = &repository.repo().slug;
    let pull = repository
        .github("GET", &format!("repos/{slug}/pulls/{number}"), None)
        .await?;
    let mut facts = BTreeMap::new();
    let merged = pull["merged"].as_bool() == Some(true)
        || pull["merged_at"].as_str().is_some_and(|at| !at.is_empty());
    let state = if merged {
        Some("merged")
    } else {
        pull["state"].as_str()
    };
    put(&mut facts, "state", state);
    put(&mut facts, "draft", pull["draft"].as_bool().and_then(yes));
    let head = pull["head"]["sha"].as_str().filter(|head| commit_ok(head));
    put(&mut facts, "head", head);
    put(&mut facts, "base", pull["base"]["ref"].as_str());
    let conflict = match (
        pull["mergeable"].as_bool(),
        pull["mergeable_state"].as_str(),
    ) {
        (_, Some("dirty")) | (Some(false), _) => yes(true),
        (Some(true), _) => yes(false),
        _ => None,
    };
    put(&mut facts, "conflict", conflict);
    let comments = pull["review_comments"].as_u64().map(|n| n.to_string());
    put(&mut facts, "comments", comments.as_deref());
    let endpoint = format!("repos/{slug}/pulls/{number}/reviews?per_page=100");
    let reviews = repository.github("GET", &endpoint, None).await?;
    let me = repository.login();
    let mut latest: BTreeMap<String, String> = BTreeMap::new();
    let mut others = 0;
    for review in reviews.as_array().into_iter().flatten() {
        let state = review["state"].as_str().unwrap_or_default();
        if state.is_empty() || state == "PENDING" {
            continue;
        }
        let login = review["user"]["login"].as_str().unwrap_or_default();
        if !me.is_some_and(|me| me.eq_ignore_ascii_case(login)) {
            others += 1;
        }
        if matches!(state, "APPROVED" | "CHANGES_REQUESTED" | "DISMISSED") {
            latest.insert(login.to_ascii_lowercase(), state.to_owned());
        }
    }
    let said = |wanted: &str| latest.values().any(|state| state == wanted);
    let requested = said("CHANGES_REQUESTED");
    put(&mut facts, "approved", yes(said("APPROVED") && !requested));
    put(&mut facts, "changes requested", yes(requested));
    put(&mut facts, "reviews", Some(others.to_string().as_str()));
    if let Some(head) = head {
        let endpoint = format!("repos/{slug}/commits/{head}/check-suites");
        let suites = repository.github("GET", &endpoint, None).await?;
        put(&mut facts, "checks", Some(checks_of(&suites)));
    }
    Ok(facts)
}

/// How a commit's check suites went, as GitHub lists them: none, pending, passed or failed.
fn checks_of(suites: &Value) -> &'static str {
    let suites: Vec<&Value> = suites["check_suites"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    if suites.is_empty() {
        return "none";
    }
    if suites.iter().any(|suite| suite["status"] != "completed") {
        return "pending";
    }
    let passed = suites.iter().all(|suite| {
        matches!(
            suite["conclusion"].as_str(),
            Some("success" | "neutral" | "skipped")
        )
    });
    if passed { "passed" } else { "failed" }
}

/// Pull request `number` of `repository` on Azure Repos, whole.
async fn shown_azure_pull(repository: &Repository, number: u64) -> Result<Value, String> {
    let azure = repository.azure()?;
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
    let pull = repository.az(&args).await?;
    if let Err(why) = azure.holds_pull_request(&pull) {
        return Err(format!(
            "pull request {number} isn't in {}: {why}",
            repository.repo()
        ));
    }
    Ok(pull)
}

/// The facts of pull request `number` of `repository` on Azure Repos: its state, its head and
/// base, whether it is a draft, its reviewers' votes (approved, changes requested, and how many
/// others voted), and whether it conflicts.
async fn azure_pull(
    repository: &Repository,
    number: u64,
) -> Result<BTreeMap<String, String>, String> {
    let azure = repository.azure()?;
    let pull = shown_azure_pull(repository, number).await?;
    let mut facts = BTreeMap::new();
    let state = match pull["status"].as_str() {
        Some("active") => Some("open"),
        Some("completed") => Some("merged"),
        Some("abandoned") => Some("closed"),
        other => other,
    };
    put(&mut facts, "state", state);
    put(&mut facts, "draft", pull["isDraft"].as_bool().and_then(yes));
    let head = pull["lastMergeSourceCommit"]["commitId"].as_str();
    put(&mut facts, "head", head.filter(|head| commit_ok(head)));
    let base = pull["targetRefName"].as_str();
    put(
        &mut facts,
        "base",
        base.map(|base| base.trim_start_matches("refs/heads/")),
    );
    let conflict = match pull["mergeStatus"].as_str() {
        Some("conflicts") => yes(true),
        Some("succeeded") => yes(false),
        _ => None,
    };
    put(&mut facts, "conflict", conflict);
    let me = repository.login();
    let mut votes = Vec::new();
    let mut others = 0;
    for reviewer in pull["reviewers"].as_array().into_iter().flatten() {
        let vote = reviewer["vote"].as_i64().unwrap_or_default();
        if vote == 0 {
            continue;
        }
        votes.push(vote);
        let who = reviewer["uniqueName"].as_str().unwrap_or_default();
        if !me.is_some_and(|me| me.eq_ignore_ascii_case(who)) {
            others += 1;
        }
    }
    let requested = votes.iter().any(|vote| *vote <= -5);
    let approved = votes.iter().any(|vote| *vote >= 5) && !requested;
    put(&mut facts, "approved", yes(approved));
    put(&mut facts, "changes requested", yes(requested));
    put(&mut facts, "reviews", Some(others.to_string().as_str()));
    let route = [("pullRequestId", number.to_string())];
    let threads = repository
        .invoke(&azure, "git", "pullRequestThreads", &route, "GET", None)
        .await?;
    // Others' comments only: the handlers' own would wake their follows again.
    let theirs = |comment: &&Value| {
        let by = comment["author"]["uniqueName"].as_str().unwrap_or_default();
        let content = comment["content"].as_str().unwrap_or_default();
        stand_in_label(content).is_none() && !me.is_some_and(|me| me.eq_ignore_ascii_case(by))
    };
    let comments = threads["value"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|thread| thread["isDeleted"].as_bool() != Some(true))
        .flat_map(|thread| thread["comments"].as_array().into_iter().flatten())
        .filter(|comment| {
            comment["isDeleted"].as_bool() != Some(true)
                && comment["commentType"]
                    .as_str()
                    .is_none_or(|kind| kind == "text")
        })
        .filter(theirs)
        .count();
    put(&mut facts, "comments", Some(comments.to_string().as_str()));
    Ok(facts)
}

/// The facts of work item `id` in the project of `repository` on Azure Repos: its state, and
/// that state's category (Proposed, InProgress, Resolved, Completed or Removed).
async fn work_item(repository: &Repository, id: u64) -> Result<BTreeMap<String, String>, String> {
    let azure = repository.azure()?;
    let (named, organization) = (
        format!("--id={id}"),
        format!("--organization={}", azure.organization_url()),
    );
    let args = [
        "boards",
        "work-item",
        "show",
        &named,
        &organization,
        "--output",
        "json",
    ];
    let item = repository.az(&args).await?;
    let fields = &item["fields"];
    let project = fields["System.TeamProject"].as_str().unwrap_or_default();
    if !project.eq_ignore_ascii_case(&azure.project) {
        return Err(format!(
            "work item {id} isn't in the project of {}",
            repository.repo()
        ));
    }
    let state = fields["System.State"].as_str().unwrap_or_default();
    let kind = fields["System.WorkItemType"].as_str().unwrap_or_default();
    if state.is_empty() || kind.is_empty() || kind.chars().any(char::is_control) {
        return Err(format!(
            "Azure Boards didn't say the state of work item {id}"
        ));
    }
    let route = [("type", kind.to_owned())];
    let states = repository
        .invoke(&azure, "wit", "workItemTypeStates", &route, "GET", None)
        .await?;
    let category = states["value"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|known| known["name"].as_str() == Some(state))
        .and_then(|known| known["category"].as_str());
    let mut facts = BTreeMap::new();
    put(&mut facts, "state", Some(state));
    put(&mut facts, "category", category);
    Ok(facts)
}

/// The facts of issue `number` of `repository` on GitHub: its state, and why it closed once it
/// is closed.
async fn issue(repository: &Repository, number: u64) -> Result<BTreeMap<String, String>, String> {
    let slug = &repository.repo().slug;
    let endpoint = format!("repos/{slug}/issues/{number}");
    let issue = repository.github("GET", &endpoint, None).await?;
    let mut facts = BTreeMap::new();
    put(&mut facts, "state", issue["state"].as_str());
    if issue["state"].as_str() == Some("closed") {
        put(&mut facts, "reason", issue["state_reason"].as_str());
    }
    Ok(facts)
}

/// The most pull requests of a repository a follow-through reads to find its plan's: the
/// newest, a page of its host's list.
const MAX_PULLS_LISTED: usize = 100;
/// The most of a pull request's description Azure DevOps gives in a list, in UTF-16 units.
const AZURE_LISTED_CHARS: usize = 400;
/// How far this machine's clock, which a run's ID is from, may be ahead of Azure DevOps'.
const CLOCKS_APART_MS: u64 = 60 * 60 * 1000;

/// Reads what the follow-through `through` follows with `reading` (#2193): `thing`, the issue or
/// work item its plan started for, then that plan's pull request in the repository it works in,
/// each with its repository's account. Its facts: the issue's or work item's, each named `item
/// …` (`item state`, an issue's `item reason` once it is closed, a work item's `item
/// category`); then, once it found its pull request (see [`find_pull`]), which it is (`pull
/// request`) and its facts, as a pull request follow reads them.
pub(super) async fn through(
    reading: &Reading<'_>,
    thing: &Thing,
    through: &Through,
) -> Result<Read, Missed> {
    let item = match thing {
        Thing::Issue { repo, number } => issue(&reached(reading, repo).await?, *number).await,
        Thing::WorkItem { repo, id } => work_item(&reached(reading, repo).await?, *id).await,
        _ => Err(format!(
            "a follow-through follows an issue or a work item, not {}",
            thing.describe()
        )),
    };
    let mut facts: BTreeMap<String, String> = item
        .map_err(failed)?
        .into_iter()
        .map(|(name, value)| (format!("item {name}"), value))
        .collect();
    let repository = reached(reading, &through.repo).await?;
    let pull = match through.pull {
        Some(number) => Some(number),
        None => find_pull(reading.profile, &repository, &through.run)
            .await
            .map_err(failed)?,
    };
    if let Some(number) = pull {
        let read = if repository.on_github() {
            github_pull(&repository, number).await
        } else {
            azure_pull(&repository, number).await
        };
        facts.extend(read.map_err(failed)?);
        let named = format!("{}#{number}", through.repo);
        put(&mut facts, "pull request", Some(&named));
    }
    Ok(Read {
        facts,
        pull,
        ..Read::default()
    })
}

/// The pull request of `repository` that the plan that started as run `run` opened, if it is
/// open yet: of its newest [`MAX_PULLS_LISTED`], the oldest whose description names that run,
/// or a saved run that resumes it (see [`plan_runs`]), as a pull request step's description
/// does ("… their plan 12 (run `<run>`)"). Where Proofkin's own part is marked, only that part
/// counts: what comes before it (#4643) can name another plan's run. Azure DevOps cuts the
/// descriptions it lists, and what a description starts with can take all it gives: there, one
/// that was cut is read whole when it names the run or may be the plan's (see [`cut_in_list`]).
async fn find_pull(
    profile: &Profile,
    repository: &Repository,
    run: &str,
) -> Result<Option<u64>, String> {
    let runs = plan_runs(profile, run)?;
    let names_run = |text: &str| {
        let own = crate::pulls::body::own_part(text).map_or(text, |own| &text[own]);
        runs.iter()
            .any(|run| own.contains(&format!("(run `{run}`)")))
    };
    let (listed, body, number) = if repository.on_github() {
        let slug = &repository.repo().slug;
        let endpoint = format!(
            "repos/{slug}/pulls?state=all&sort=created&direction=desc&per_page={MAX_PULLS_LISTED}"
        );
        let listed = repository.github("GET", &endpoint, None).await?;
        (listed, "body", "number")
    } else {
        let azure = repository.azure()?;
        let args = [
            "repos".to_owned(),
            "pr".to_owned(),
            "list".to_owned(),
            format!("--organization={}", azure.organization_url()),
            format!("--project={}", azure.project),
            format!("--repository={}", azure.repository),
            "--status=all".to_owned(),
            format!("--top={MAX_PULLS_LISTED}"),
            "--output".to_owned(),
            "json".to_owned(),
        ];
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        (repository.az(&args).await?, "description", "pullRequestId")
    };
    let mut pulls: Vec<(u64, &Value)> = listed
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pull| Some((pull[number].as_u64()?, pull)))
        .collect();
    pulls.sort_by_key(|(number, _)| *number);
    let started = crate::factory::work::started_ms(run);
    for (number, pull) in pulls {
        let mut found = pull[body].as_str().is_some_and(names_run);
        let azure = !repository.on_github();
        if azure && (cut_in_list(pull, started) || (found && at_list_limit(pull))) {
            let whole = shown_azure_pull(repository, number).await?;
            found = whole[body].as_str().is_some_and(names_run);
        }
        if found {
            return Ok(Some(number));
        }
    }
    Ok(None)
}

/// Whether the description of `pull` is as long as Azure DevOps lists one, so may be cut.
fn at_list_limit(pull: &Value) -> bool {
    let description = pull["description"].as_str().unwrap_or_default();
    description.encode_utf16().count() >= AZURE_LISTED_CHARS
}

/// Whether `pull`, as Azure DevOps listed it, may be the one a run that started at `started`
/// opened though its description there doesn't say so: it was cut, the pull request is from a
/// task's branch, and it isn't from before the run.
fn cut_in_list(pull: &Value, started: Option<u64>) -> bool {
    let created = sources::millis(pull.get("creationDate")).and_then(|at| u64::try_from(at).ok());
    let before = matches!(
        (created, started),
        (Some(created), Some(started)) if created + CLOCKS_APART_MS < started
    );
    at_list_limit(pull)
        && pull["sourceRefName"]
            .as_str()
            .is_some_and(|source| source.starts_with("refs/heads/p2p/"))
        && !before
}

/// The runs of the plan that started as run `run`, as `profile` saved them: it, then each saved
/// run that resumes the one before, so that the pull request a resumed plan opened is found
/// too. A run that is still running has none: it is resumed only once it ended.
fn plan_runs(profile: &Profile, run: &str) -> Result<Vec<String>, String> {
    crate::profile::validate_name(run).map_err(|e| format!("its plan's run: {e:#}"))?;
    let mut runs = vec![run.to_owned()];
    let dir = profile.runs_dir();
    if !dir.join(run).join("run.json").exists() {
        return Ok(runs);
    }
    let saved = crate::runs::RunRecord::list(&dir).map_err(|e| format!("{e:#}"))?;
    while let Some(next) = saved.iter().find(|summary| {
        summary.resumes.as_deref() == runs.last().map(String::as_str) && !runs.contains(&summary.id)
    }) {
        runs.push(next.id.clone());
    }
    Ok(runs)
}

/// Whether `id`, a chat's, a channel's, a team's, a message's or a conversation's, can go in a
/// Microsoft Graph path: one word, without a path's or a query's separators.
fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.chars().count() <= MAX_ID_CHARS
        && !id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/\\?#&%'".contains(c))
}

/// The data of the first entity Work IQ's `fetch` gave, or why there is none.
fn first(got: &[Result<Value, u16>], what: &str) -> Result<Value, Missed> {
    match got.first() {
        Some(Ok(data)) => Ok(data.clone()),
        Some(Err(status)) => Err(Missed::Failed {
            why: format!("Microsoft Graph answered {status} for {what}"),
            workiq: false,
        }),
        None => Err(Missed::Failed {
            why: format!("Proofkin couldn't read {what} in Work IQ's answer"),
            workiq: false,
        }),
    }
}

/// A mail thread a follow follows: that of the mail `id`, which arrived at `at`, and its
/// conversation, once known.
struct MailThread<'a> {
    id: &'a str,
    at: u64,
    conversation: Option<&'a str>,
}

/// `thread` of `profile`'s owner through `client` (its conversation read first when it isn't
/// known): whether the owner answered after its mail, how many replies others wrote, and what
/// came new from the organization since `after`.
async fn mail_thread(
    profile: &Profile,
    client: &Client,
    meter: &mut Meter<'_>,
    thread: &MailThread<'_>,
    after: u64,
) -> Result<Read, Missed> {
    let (id, at) = (thread.id, thread.at);
    if !mail_id_ok(id) {
        return Err(failed(
            "Proofkin can't tell which mail it follows".to_owned(),
        ));
    }
    let conversation = match thread.conversation {
        Some(conversation) => conversation.to_owned(),
        None => {
            meter.take()?;
            let url = format!("/me/messages/{id}?$select=conversationId,receivedDateTime");
            let got = sources::fetch(client, &[url.as_str()]).await?;
            let message = first(&got, "the mail it follows")?;
            message["conversationId"]
                .as_str()
                .filter(|conversation| id_ok(conversation))
                .map(str::to_owned)
                .ok_or_else(|| failed("Work IQ didn't give the mail's conversation".to_owned()))?
        }
    };
    meter.take()?;
    let url = format!(
        "/me/messages?$filter=conversationId%20eq%20'{}'&$select=id,from,receivedDateTime,\
         sentDateTime,bodyPreview&$top=50",
        percent_encode(&conversation)
    );
    let got = sources::fetch(client, &[url.as_str()]).await?;
    let data = first(&got, "the mail thread")?;
    let messages = values(&data)
        .map_err(|_| failed("Proofkin couldn't read the mail thread in Work IQ's answer".into()))?;
    let owner = mail::owner(profile);
    let domain = mail::domain(profile);
    let mut answered = false;
    let mut replies = 0;
    let mut news = Vec::new();
    for message in messages {
        let sent = message
            .get("sentDateTime")
            .or_else(|| message.get("receivedDateTime"));
        let Some(when) = time_of(sent).map(sources::secs) else {
            continue;
        };
        if when <= at || message["id"].as_str() == Some(id) {
            continue;
        }
        let from = message.pointer("/from/emailAddress");
        let address = from
            .and_then(|from| from["address"].as_str())
            .unwrap_or_default();
        if owner
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(address.trim()))
        {
            answered = true;
            continue;
        }
        replies += 1;
        if when > after
            && news.len() < MAX_NEWS
            && mail::in_organization(address, domain.as_deref())
        {
            let name = from
                .and_then(|from| from["name"].as_str())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(address);
            news.push(News {
                from: cut(&redacted(name), MAX_FACT_CHARS),
                at: when,
                text: cut(
                    &redacted(message["bodyPreview"].as_str().unwrap_or_default()),
                    MAX_NEWS_CHARS,
                ),
            });
        }
    }
    let mut facts = BTreeMap::new();
    put(&mut facts, "answered", yes(answered));
    put(&mut facts, "replies", Some(replies.to_string().as_str()));
    news.sort_by_key(|news| news.at);
    Ok(Read {
        facts,
        news,
        me: None,
        conversation: Some(conversation),
        pull: None,
    })
}

/// A Teams thread a follow follows.
struct TeamsThread<'a> {
    place: &'a str,
    message: &'a str,
    team: Option<&'a str>,
    at: u64,
}

/// `thread` of `profile`'s owner through `client` (with their Teams user ID, `me`, read too
/// when it isn't known): how many replies people of the organization wrote after it was asked,
/// whether the owner did, and what came new from the organization since `after`.
async fn teams_thread(
    profile: &Profile,
    client: &Client,
    meter: &mut Meter<'_>,
    thread: &TeamsThread<'_>,
    me: Option<&str>,
    after: u64,
) -> Result<Read, Missed> {
    let tenant = audience::tenant(profile).ok_or_else(|| {
        failed(
            "Proofkin doesn't know your organization's Microsoft 365 tenant, so it can't tell \
             who wrote in the thread"
                .to_owned(),
        )
    })?;
    if !id_ok(thread.place) || !id_ok(thread.message) {
        return Err(failed(
            "Proofkin can't tell which Teams thread it follows".into(),
        ));
    }
    let url = match thread.team {
        Some(team) if id_ok(team) => channels::replies(team, thread.place, thread.message),
        Some(_) => return Err(failed("Proofkin can't tell the channel's team".into())),
        None if thread.place.to_ascii_lowercase().ends_with("@thread.tacv2") => {
            return Err(failed(
                "Proofkin doesn't know the team of the channel it follows".to_owned(),
            ));
        }
        None => chats::messages(thread.place),
    };
    let mut urls = vec![url.as_str()];
    if me.is_none() {
        urls.push(ME);
    }
    meter.take()?;
    let got = sources::fetch(client, &urls).await?;
    let read_me = got
        .get(1)
        .and_then(|me| me.as_ref().ok())
        .and_then(|me| me["id"].as_str())
        .filter(|id| id_ok(id))
        .map(str::to_owned);
    let Some(me) = me.map(str::to_owned).or_else(|| read_me.clone()) else {
        return Err(failed("Work IQ didn't give your Teams user ID".to_owned()));
    };
    let data = first(&got, "the Teams thread")?;
    let messages = values(&data).map_err(|_| {
        failed("Proofkin couldn't read the Teams thread in Work IQ's answer".into())
    })?;
    let mut wrote = false;
    let mut replies = 0;
    let mut news = Vec::new();
    for message in messages {
        let Some(when) = time_of(message.get("createdDateTime")).map(sources::secs) else {
            continue;
        };
        let deleted = message.get("deletedDateTime").is_some_and(|v| !v.is_null());
        if when <= thread.at || deleted || message["messageType"] != "message" {
            continue;
        }
        let user = message.pointer("/from/user").filter(|user| !user.is_null());
        let Some(user) = user else {
            continue;
        };
        if user["id"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case(&me))
        {
            wrote = true;
            continue;
        }
        let in_tenant = user["tenantId"]
            .as_str()
            .is_some_and(|id| id.eq_ignore_ascii_case(&tenant))
            && user["userIdentityType"] == "aadUser";
        let body = &message["body"];
        let content = body["content"].as_str().unwrap_or_default();
        let text = if body["contentType"]
            .as_str()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("html"))
        {
            html_text(content)
        } else {
            content.to_owned()
        };
        if !in_tenant || text.trim().is_empty() || stand_in_label(text.trim()).is_some() {
            continue;
        }
        replies += 1;
        if when > after && news.len() < MAX_NEWS {
            news.push(News {
                from: cut(
                    &redacted(user["displayName"].as_str().unwrap_or("someone")),
                    MAX_FACT_CHARS,
                ),
                at: when,
                text: cut(&redacted(text.trim()), MAX_NEWS_CHARS),
            });
        }
    }
    let mut facts = BTreeMap::new();
    put(&mut facts, "replies", Some(replies.to_string().as_str()));
    put(&mut facts, "you wrote", yes(wrote));
    news.sort_by_key(|news| news.at);
    Ok(Read {
        facts,
        news,
        me: read_me,
        conversation: None,
        pull: None,
    })
}

impl Read {
    /// What it read, as the facts of `seen` before: those its host couldn't tell now are the
    /// last read.
    pub fn seen(&self, before: Option<&Seen>, at: u64) -> Seen {
        let mut facts = before.map(|seen| seen.facts.clone()).unwrap_or_default();
        facts.extend(self.facts.clone());
        Seen { at, facts }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Issue #4643: of the pull requests Azure DevOps lists with a cut description, only those
    /// from a task's branch that may be from the run or later are read whole.
    #[test]
    fn a_cut_description_is_read_whole_only_when_it_may_be_the_runs() {
        let started = crate::factory::work::started_ms("20261123-064022-169d7");
        assert!(started.is_some());
        let pull = |length: usize, branch: &str, created: &str| {
            json!({
                "description": "x".repeat(length), "sourceRefName": format!("refs/heads/{branch}"),
                "creationDate": created,
            })
        };
        let (task, later) = ("p2p/alice/7-1", "2026-11-23T07:10:00.5+00:00");
        assert!(cut_in_list(&pull(400, task, later), started));
        assert!(!cut_in_list(&pull(399, task, later), started), "whole");
        assert!(!cut_in_list(&pull(400, "ada/fix", later), started));
        let clocks_apart = "2026-11-23T06:00:00+00:00";
        assert!(cut_in_list(&pull(400, task, clocks_apart), started));
        let before = pull(400, task, "2026-11-22T06:40:00+00:00");
        assert!(!cut_in_list(&before, started));
        assert!(cut_in_list(&before, None), "its run's start isn't known");
    }
}
