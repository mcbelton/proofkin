//! What the lead tools read of GitHub, and the issues and reviews they post there
//! ([`LeadGithub`]), through the profile's tracker, linked repositories and account.

use super::*;

/// How much of a pull request's diff and body the model reads, in characters.
const MAX_DIFF_CHARS: usize = 40_000;
const MAX_BODY_CHARS: usize = 10_000;

/// What the lead tools read of GitHub: the tracker's board and issues, and pull requests.
#[async_trait]
pub(super) trait LeadGithub: Send + Sync {
    /// The board's items, as `GET /api/tracker/items` gives them.
    async fn board_items(&self, profile: &Profile) -> Result<Value>;
    /// Issue `number` of `repo` (none: the tracker's).
    async fn read_issue(&self, profile: &Profile, repo: Option<&str>, number: u64)
    -> Result<Value>;
    /// Pull request `number` of `repo`, a linked repository (none: `folder`'s).
    async fn read_pull_request(
        &self,
        profile: &Profile,
        folder: &str,
        repo: Option<&str>,
        number: u64,
    ) -> Result<Value>;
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
    /// linked repository (none: `folder`'s).
    async fn item_state(
        &self,
        profile: &Profile,
        folder: &str,
        kind: after::ItemKind,
        repo: Option<&str>,
        number: u64,
    ) -> Result<(String, after::ItemState)>;
    /// GitHub's APIs as releases of `repo` (none: the tracker's) are read and published, with
    /// the repository's `owner/name` (see [`crate::release_notes::signed_in`]).
    fn releases(
        &self,
        profile: &Profile,
        repo: Option<&str>,
    ) -> Result<(Arc<dyn crate::release_publish::GitHub>, String)>;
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

/// Linked repository `repo` (none: `folder`'s), with the profile's GitHub account.
fn linked_repo(
    profile: &Profile,
    folder: &str,
    repo: Option<&str>,
) -> Result<(crate::github::Repo, crate::github::GithubCredentials)> {
    let creds = profile.github()?;
    let repos = crate::github::RepoStore::load(&profile.repos_path())?;
    let repo = match repo {
        Some(slug) => repos
            .repos
            .iter()
            .find(|r| r.slug.eq_ignore_ascii_case(slug))
            .with_context(|| format!("{slug} isn't a repository this agent links"))?,
        None => repos.get(folder)?,
    }
    .clone();
    Ok((repo, creds))
}

/// [`LeadGithub`] with the profile's tracker, linked repositories and GitHub account.
pub(super) struct LiveGithub;

const PULL_REQUEST: &str = "query LeadPullRequest($owner: String!, $name: String!, \
    $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { \
    id number title url state isDraft body headRefName headRefOid baseRefName mergeable \
    reviewDecision author { login } } } }";

#[async_trait]
impl LeadGithub for LiveGithub {
    fn releases(
        &self,
        profile: &Profile,
        repo: Option<&str>,
    ) -> Result<(Arc<dyn crate::release_publish::GitHub>, String)> {
        let (api, slug) = crate::release_notes::signed_in(profile, repo)?;
        Ok((Arc::new(api), slug))
    }

    async fn file_issue(&self, profile: &Profile, issue: &IssueToFile) -> Result<Filed> {
        crate::tracker::open_for(profile, issue.kind)
            .await?
            .context("this agent has no tracker: link one to file issues")?
            .file_issue(issue)
            .await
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
        let diff = match pull_diff(&repo, &creds, number).await {
            Ok(diff) => develop::cut(&diff, MAX_DIFF_CHARS),
            Err(e) => {
                notes.push(format!("Couldn't read the diff: {e:#}"));
                String::new()
            }
        };
        Ok(json!({
            "repo": repo.slug,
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
            "body": develop::cut(text("body"), MAX_BODY_CHARS),
            "checks": checks,
            "failed_check": failed,
            "review_threads": threads,
            "diff": diff,
            "notes": notes,
        }))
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
        use after::{ItemKind, ItemState};

        let (slug, creds) = match (kind, repo) {
            (ItemKind::PullRequest, repo) => {
                let (repo, creds) = linked_repo(profile, folder, repo)?;
                (repo.slug, creds)
            }
            (ItemKind::Issue, Some(repo)) => (repo.to_owned(), profile.github()?),
            (ItemKind::Issue, None) => {
                let path = crate::tracker::Slot::Main.path(profile);
                let config = crate::tracker::TrackerConfig::load(&path)?.context(
                    "this agent has no tracker: give the issue's repository as owner/name",
                )?;
                (config.repo, profile.github()?)
            }
        };
        let api = crate::tracker::GhApi::new(creds);
        let state = match kind {
            ItemKind::Issue => {
                let issue = api
                    .rest("GET", &format!("repos/{slug}/issues/{number}"), None)
                    .await?;
                if issue.get("pull_request").is_some_and(|p| !p.is_null()) {
                    bail!("{slug}#{number} is a pull request: give it as pull_request");
                }
                match (issue["state"].as_str(), issue["state_reason"].as_str()) {
                    (Some("closed"), Some("not_planned" | "duplicate")) => ItemState::NotPlanned,
                    // An issue closed before GitHub kept reasons has none.
                    (Some("closed"), _) => ItemState::Completed,
                    _ => ItemState::Open,
                }
            }
            ItemKind::PullRequest => {
                let pull = api
                    .rest("GET", &format!("repos/{slug}/pulls/{number}"), None)
                    .await?;
                let merged =
                    pull["merged"].as_bool() == Some(true) || pull["merged_at"].as_str().is_some();
                match (pull["state"].as_str(), merged) {
                    (_, true) => ItemState::Merged,
                    (Some("closed"), false) => ItemState::ClosedUnmerged,
                    _ => ItemState::Open,
                }
            }
        };
        Ok((slug, state))
    }
}

/// Pull request `number`'s diff, as `gh pr diff` gives it.
async fn pull_diff(
    repo: &crate::github::Repo,
    creds: &crate::github::GithubCredentials,
    number: u64,
) -> Result<String> {
    let mut cmd = creds.gh_command();
    cmd.args([
        "pr",
        "diff",
        &number.to_string(),
        "--repo",
        &format!("{}/{}", repo.host, repo.slug),
    ]);
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .context("GitHub didn't answer the diff request")?
        .context("running gh pr diff")?;
    if !out.status.success() {
        bail!(
            "gh pr diff failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
