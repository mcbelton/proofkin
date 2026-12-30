//! The Inbox's GitHub source: the owner's GitHub notifications, read once for each account
//! that a repository on for the Inbox uses (see [`crate::repo_account`]): a gh auth account by
//! its host and login, a token by the repository it was given for. Accounts on several hosts,
//! github.com and GitHub Enterprise (`*.ghe.com`, or a server's own host), each keep their own
//! checkpoint.
//!
//! A look asks `gh api notifications` with the account's token in gh's environment, sending
//! back GitHub's `Last-Modified` as `If-Modified-Since`: when nothing changed, GitHub answers
//! 304, which costs no rate limit, and the look is that one call. It looks no more often than
//! GitHub's `X-Poll-Interval` asks, and reads at most [`super::MAX_PAGES`] pages. Only
//! notifications of [`REASONS`] (an issue or pull request assigned to the owner, a review
//! requested of them, a mention of them or their team) about a repository on for the Inbox
//! with that account become items, each keeping that repository's account to act with later
//! (see [`crate::inbox::Arrived::account`]). Each call is in the agent's audit log (see
//! [`crate::audit::InboxCallRecord`]).
//!
//! A notification for an assignment or a review request asks the owner directly (see [`Ask`])
//! unless the thread's latest change is a comment (see [`commented`]): GitHub keeps a thread's
//! reason while people comment on it. A mention is chatter here, as later comments on the
//! thread keep that reason too; Teams and mail @mentions ask.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Look, MAX_PAGES, Meter, OnRepo, Stop, Tools, millis, secs, text_of};
use crate::audit::InboxCallOutcome;
use crate::inbox::{Arrived, Ask, Ref, Sender, Source};
use crate::repo_account::{Connected, RepoAccount, RepoHost, RepoRef};

/// The notifications' reasons that become items: an issue or pull request assigned to the
/// owner, a review requested of them, a mention of them or of their team.
pub const REASONS: [&str; 4] = ["assign", "review_requested", "mention", "team_mention"];
/// The first page of the notifications.
pub const FIRST_PAGE: &str = "notifications?per_page=50";
/// What the audit log says the source called.
const CALL: &str = "gh api notifications";
/// How long a call may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// The least a look waits between looks with an account, when GitHub says nothing.
const MIN_POLL_SECS: u64 = 60;
/// The most an account waits for GitHub's `X-Poll-Interval`: an hour.
const MAX_POLL_SECS: u64 = 60 * 60;

/// What the GitHub source keeps between looks, by account (see [`Login::key`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Checkpoint {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub accounts: BTreeMap<String, AccountCheckpoint>,
}

/// What the GitHub source keeps for one account: no notification, only times.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountCheckpoint {
    /// GitHub's `Last-Modified` of the notifications, sent back as `If-Modified-Since`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// Not to look before, as GitHub's `X-Poll-Interval` asks, in seconds since the Unix
    /// epoch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
    /// When the newest notification read was updated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub newest: Option<u64>,
}

/// An account that repositories on for the Inbox use on a GitHub host, and those
/// repositories.
struct Login<'a> {
    host: &'a str,
    account: &'a RepoAccount,
    repos: Vec<&'a RepoRef>,
}

impl Login<'_> {
    /// Its key: the host and the gh auth account's login, or the host and the repository a
    /// token was given for.
    fn key(&self) -> String {
        match self.account {
            RepoAccount::GhAuth { user } => format!("{}/{user}", self.host),
            _ => format!("{} token of {}", self.host, self.repos[0].slug),
        }
    }
}

/// The accounts the GitHub repositories of `repos` use, each once.
fn logins(repos: &[OnRepo]) -> Vec<Login<'_>> {
    let mut logins: Vec<Login> = Vec::new();
    for (settings, account) in repos {
        let repo = &settings.repo;
        if repo.host_kind() != RepoHost::Github || account.host() != RepoHost::Github {
            continue;
        }
        let shared = matches!(account, RepoAccount::GhAuth { .. });
        let same = logins.iter_mut().find(|login| {
            shared && login.host.eq_ignore_ascii_case(&repo.host) && login.account == account
        });
        match same {
            Some(login) => login.repos.push(repo),
            None => logins.push(Login {
                host: &repo.host,
                account,
                repos: vec![repo],
            }),
        }
    }
    logins
}

/// Reads the notifications of each account the GitHub repositories on for the Inbox use
/// (`repos`) that is due at `now` (seconds since the Unix epoch), from `old`, with `tools`,
/// each call taken from `meter`. An account that fails keeps its checkpoint and doesn't stop
/// the others; the look fails when all of them do.
pub async fn look(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    old: &Checkpoint,
    repos: &[OnRepo],
    now: u64,
) -> Result<Look<Checkpoint>, Stop> {
    let logins = logins(repos);
    let mut look: Look<Checkpoint> = Look::default();
    let mut failed = Vec::new();
    for login in &logins {
        let key = login.key();
        let was = old.accounts.get(&key).cloned().unwrap_or_default();
        if was.next.is_some_and(|at| now < at) {
            look.next.accounts.insert(key, was);
            continue;
        }
        match one(tools, meter, login, &was, now).await {
            Ok((items, next)) => {
                look.items.extend(items);
                look.next.accounts.insert(key, next);
            }
            Err(Stop::Failed { why, .. }) => {
                failed.push(format!("{key}: {why}"));
                look.next.accounts.insert(key, was);
            }
            Err(budget) => return Err(budget),
        }
    }
    if !failed.is_empty() && failed.len() == logins.len() {
        return Err(Stop::failed(failed.join("; ")));
    }
    look.problems = failed;
    Ok(look)
}

/// Reads the notifications of `login` from `was` at `now`.
async fn one(
    tools: &Tools<'_>,
    meter: &mut Meter<'_>,
    login: &Login<'_>,
    was: &AccountCheckpoint,
    now: u64,
) -> Result<(Vec<Arrived>, AccountCheckpoint), Stop> {
    let first = login.repos[0];
    let described = login.account.describe(first);
    let mut next = was.clone();
    let mut items = Vec::new();
    let mut endpoint = FIRST_PAGE.to_owned();
    let mut since = was.last_modified.clone();
    let mut poll = MIN_POLL_SECS;
    for page in 0..MAX_PAGES {
        let token = crate::repo_account::token_source(first, login.account, tools.store, tools.gh)
            .await
            .map_err(|e| Stop::failed(format!("{e:#}")))?;
        let (page_at, since_then) = (endpoint.as_str(), since.as_deref());
        let ask = |token: String| {
            let taken = meter.take();
            async move {
                Ok(match taken {
                    Ok(()) => Ok(call(tools, login.host, &token, page_at, since_then).await),
                    Err(stop) => Err(stop),
                })
            }
        };
        let refused = |answered: &Result<Result<Answer, String>, Stop>| matches!(answered, Ok(Ok(answer)) if answer.status == 401);
        let answered = token
            .call(login.host, &login.account.login(), refused, ask)
            .await
            .map_err(|e| Stop::failed(format!("{e:#}")))??;
        let answer = match answered.and_then(|answer| answer.taken(login.host)) {
            Ok(answer) => answer,
            Err(why) => {
                tools.record(
                    Source::Github,
                    CALL,
                    login.host,
                    &described,
                    InboxCallOutcome::Failed,
                    0,
                );
                return Err(Stop::failed(why));
            }
        };
        if page == 0 {
            if let Some(interval) = answer.header("x-poll-interval") {
                poll = interval.parse().unwrap_or(MIN_POLL_SECS);
            }
            if let Some(modified) = answer.header("last-modified").filter(|v| header_ok(v)) {
                next.last_modified = Some(modified.to_owned());
            }
        }
        if answer.status == 304 {
            tools.record(
                Source::Github,
                CALL,
                login.host,
                &described,
                InboxCallOutcome::NotModified,
                0,
            );
            break;
        }
        let threads: Vec<Value> = serde_json::from_str(&answer.body)
            .map_err(|_| Stop::failed("Proofkin couldn't read GitHub's notifications"))?;
        let before = items.len();
        for thread in &threads {
            let Some(updated) = millis(thread.get("updated_at")).map(secs) else {
                continue;
            };
            if was.newest.is_some_and(|newest| updated <= newest) {
                continue;
            }
            next.newest = Some(next.newest.unwrap_or(0).max(updated));
            if let Some(arrived) = notification(thread, login, updated) {
                items.push(arrived);
            }
        }
        tools.record(
            Source::Github,
            CALL,
            login.host,
            &described,
            InboxCallOutcome::Ok,
            items.len() - before,
        );
        match answer.header("link").and_then(next_page) {
            Some(page) => {
                endpoint = page;
                since = None;
            }
            None => break,
        }
    }
    next.next = Some(now + poll.clamp(MIN_POLL_SECS, MAX_POLL_SECS));
    Ok((items, next))
}

/// GitHub's answer, as `gh api --include` shows it: its status, headers and body.
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Answer {
    /// What `gh api --include` printed: the status line, the headers, a blank line and the
    /// body.
    fn parse(out: &str) -> Option<Self> {
        let out = out.trim_start();
        let (head, body) = out
            .split_once("\r\n\r\n")
            .or_else(|| out.split_once("\n\n"))
            .unwrap_or((out, ""));
        let mut lines = head.lines();
        let status = lines.next()?;
        if !status.starts_with("HTTP/") {
            return None;
        }
        let status = status.split_whitespace().nth(1)?.parse().ok()?;
        let headers = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        Some(Self {
            status,
            headers,
            body: body.to_owned(),
        })
    }

    /// It, if `host` gave what it was asked for or said nothing changed; else why not, in
    /// Proofkin's words.
    fn taken(self, host: &str) -> Result<Self, String> {
        match self.status {
            200 | 304 => Ok(self),
            401 => Err(format!(
                "GitHub refused the account's token (HTTP 401) on {host}"
            )),
            403 => Err(format!(
                "the account may not read its notifications on {host} (HTTP 403): a token needs \
                 the notifications scope, or the organization's approval (SSO)"
            )),
            status => Err(format!("GitHub answered {status} on {host}")),
        }
    }

    /// The header `name` (in lower case).
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Whether `value` can go back to GitHub in a header: printable ASCII on one line.
fn header_ok(value: &str) -> bool {
    !value.is_empty() && value.len() <= 100 && value.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// Asks `host` for `endpoint` with `token`, sending `since` as `If-Modified-Since`: GitHub's
/// answer, whatever its status, or why there is none, in Proofkin's words.
async fn call(
    tools: &Tools<'_>,
    host: &str,
    token: &str,
    endpoint: &str,
    since: Option<&str>,
) -> Result<Answer, String> {
    let header = since.map(|since| format!("If-Modified-Since: {since}"));
    let mut args = vec!["api", "--hostname", host, "--include", "--method", "GET"];
    if let Some(header) = &header {
        args.extend(["--header", header.as_str()]);
    }
    args.push(endpoint);
    let mut cmd = tools.gh.command(&args);
    cmd.envs([
        ("GH_TOKEN", token),
        ("GH_ENTERPRISE_TOKEN", token),
        ("GH_HOST", host),
    ]);
    let out = match tokio::time::timeout(TIMEOUT, tools.gh.run(&mut cmd)).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("{e:#}")),
        Err(_) => return Err("gh api notifications didn't answer in a minute".to_owned()),
    };
    // gh exits with an error for a 304, which it prints with its headers all the same.
    match Answer::parse(&String::from_utf8_lossy(&out.stdout)) {
        Some(answer) => Ok(answer),
        None => {
            let said = String::from_utf8_lossy(&out.stderr);
            let said = crate::redact::redact(said.trim()).0;
            Err(format!(
                "gh api notifications failed: {}",
                crate::runs::one_line(&said)
            ))
        }
    }
}

/// The endpoint of the next page in GitHub's `Link` header, if it names one of the
/// notifications.
fn next_page(link: &str) -> Option<String> {
    let next = link.split(',').find(|part| part.contains("rel=\"next\""))?;
    let url = next.split(';').next()?.trim();
    let url = url.strip_prefix('<')?.strip_suffix('>')?;
    let (_, rest) = url.split_once("://")?;
    let (_, path) = rest.split_once('/')?;
    let path = path.strip_prefix("api/v3/").unwrap_or(path);
    let ok = path.starts_with("notifications?")
        && path.len() <= 300
        && !path.chars().any(|c| c.is_whitespace() || c.is_control());
    ok.then(|| path.to_owned())
}

/// The notification `thread` of `login`, updated at `updated` (seconds since the Unix epoch),
/// as an item, if it counts: one of [`REASONS`], about one of the login's repositories.
fn notification(thread: &Value, login: &Login<'_>, updated: u64) -> Option<Arrived> {
    let reason = text_of(thread, "reason");
    let what = match reason {
        "assign" => "assigned to you",
        "review_requested" => "your review is requested",
        "mention" => "you were mentioned",
        "team_mention" => "your team was mentioned",
        _ => return None,
    };
    let full_name = text_of(thread.get("repository")?, "full_name");
    let repo = login
        .repos
        .iter()
        .find(|repo| repo.slug.eq_ignore_ascii_case(full_name))?;
    let subject = thread.get("subject")?;
    let title = text_of(subject, "title");
    let number = text_of(subject, "url")
        .rsplit('/')
        .next()
        .and_then(|n| n.parse::<u64>().ok())
        .filter(|n| *n > 0);
    let named = format!("{}/{}", login.host, repo.slug);
    let web = format!("https://{}/{}", login.host, repo.slug);
    let (kind, link, refs) = match (text_of(subject, "type"), number) {
        ("PullRequest", Some(number)) => (
            "pull request",
            format!("{web}/pull/{number}"),
            vec![Ref::PullRequest {
                repo: named.clone(),
                number,
            }],
        ),
        ("Issue", Some(number)) => (
            "issue",
            format!("{web}/issues/{number}"),
            vec![Ref::Issue {
                repo: named.clone(),
                number,
            }],
        ),
        _ => ("notification", web, Vec::new()),
    };
    let id = text_of(thread, "id");
    if id.is_empty() {
        return None;
    }
    let standing_ask = match reason {
        "assign" => Some(Ask::Assignment),
        "review_requested" => Some(Ask::ReviewRequest),
        _ => None,
    };
    let ask = standing_ask.filter(|_| !commented(subject));
    Some(Arrived {
        id: format!("{}/{id}@{updated}", login.host),
        at: updated,
        sender: Sender {
            id: login.host.to_owned(),
            name: "GitHub".to_owned(),
        },
        place: named,
        place_name: None,
        link: Some(link),
        subject: title.to_owned(),
        text: format!("On GitHub, {what} on the {kind} {title:?}"),
        refs,
        account: Some(Connected {
            repo: (*repo).clone(),
            account: login.account.clone(),
        }),
        cc_only: false,
        answered: false,
        ask,
        standing_ask,
        conversation: None,
    })
}

/// Whether the latest change to a notification's `subject` was a comment: its
/// `latest_comment_url` names something other than the subject itself. A thread's reason
/// stays as it was while people comment on it, so only a change that isn't a comment is a new
/// assignment or review request.
fn commented(subject: &Value) -> bool {
    let latest = text_of(subject, "latest_comment_url");
    !latest.is_empty() && latest != text_of(subject, "url")
}
