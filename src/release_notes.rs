//! Release notes (`proofkin release notes`): the pull requests merged into a repository's
//! default branch since its last release, grouped by the kind of the issues they closed.
//!
//! The last release is the repository's latest published release unless a tag is named;
//! the repository is the one the profile's tracker uses unless one is named. A pull request
//! counts when GitHub merged it into the default branch after the tag's commit was
//! committed, and it isn't that commit's own pull request. Each comes with its title,
//! number, author and the issues it closed, with their titles and kind labels (`feature`,
//! `enhancement`, `bug`, `documentation`, `task`, the labels tracked runs give their
//! issues). A pull request goes under the first of those kinds its issues have, else under
//! Other. Everything is read with GitHub's GraphQL API and the profile's GitHub sign-in,
//! as the tracker does ([`crate::tracker::Api`]).

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, FixedOffset};
use serde::Serialize;
use serde_json::{Value, json};

use crate::profile::Profile;
use crate::tracker::{Api, GhApi, Reply, Slot, TrackerConfig};

/// The kind labels, in the order their groups come, with each group's heading.
pub const KINDS: [(&str, &str); 5] = [
    ("feature", "Features"),
    ("enhancement", "Enhancements"),
    ("bug", "Bug fixes"),
    ("documentation", "Documentation"),
    ("task", "Tasks"),
];
/// The group of pull requests whose issues have no kind label.
const OTHER: (&str, &str) = ("other", "Other");
/// Merged pull requests read in one request.
const PAGE: u64 = 50;
/// The most pages of merged pull requests read.
const MAX_PAGES: usize = 20;
/// The most issues read of what one pull request closed.
const MAX_ISSUES: u64 = 25;

const REPO_QUERY: &str = "query ReleaseRepo($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { id nameWithOwner defaultBranchRef { name } latestRelease { tagName tagCommit { oid committedDate } } } }";

/// A tag's commit, through up to two annotated tags.
const TAG_QUERY: &str = "query ReleaseTag($owner: String!, $name: String!, $ref: String!) { repository(owner: $owner, name: $name) { ref(qualifiedName: $ref) { target { oid ... on Commit { committedDate } ... on Tag { target { oid ... on Commit { committedDate } ... on Tag { target { oid ... on Commit { committedDate } } } } } } } } }";

const PULLS_QUERY: &str = "query MergedPulls($owner: String!, $name: String!, $branch: String!, $first: Int!, $issues: Int!, $after: String) { repository(owner: $owner, name: $name) { pullRequests(baseRefName: $branch, states: MERGED, first: $first, after: $after, orderBy: {field: UPDATED_AT, direction: DESC}) { pageInfo { hasNextPage endCursor } nodes { number title url mergedAt updatedAt author { login } mergeCommit { oid } labels(first: 20) { nodes { name } } milestone { state } closingIssuesReferences(first: $issues) { nodes { number title url repository { nameWithOwner } labels(first: 20) { nodes { name } } milestone { state } } } } } } }";

/// Signals from the same merge window as the notes, not part of the notes' public JSON.
#[derive(Default)]
pub(crate) struct Signals {
    pub urgent: bool,
    pub completed_set: bool,
    /// GitHub's GraphQL id of the repository.
    pub node: Option<String>,
}

impl Signals {
    fn observe(&mut self, item: &Value) {
        self.completed_set |= item["milestone"]["state"] == "CLOSED";
        self.urgent |= item["labels"]["nodes"].as_array().is_some_and(|labels| {
            labels.iter().any(|label| {
                label["name"].as_str().is_some_and(|name| {
                    name.eq_ignore_ascii_case("P0") || name.eq_ignore_ascii_case("P1")
                })
            })
        });
    }
}

/// What was merged since a repository's last release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseNotes {
    /// `owner/repo`.
    pub repo: String,
    /// The default branch the pull requests were merged into.
    pub branch: String,
    /// The last release's tag.
    pub since: String,
    /// The tag's commit.
    pub since_commit: String,
    /// The kinds with pull requests, in [`KINDS`] order, then Other.
    pub groups: Vec<Group>,
    /// What wasn't read, if anything.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Group {
    /// The kind label (`feature`, ...), or `other`.
    pub kind: String,
    pub title: String,
    /// In the order they were merged.
    pub pull_requests: Vec<PullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    /// The author's login (none for a deleted account).
    pub author: Option<String>,
    pub merged_at: String,
    /// The commit it merged as: an automatic release lists only those its tag has.
    #[serde(skip)]
    pub merge_commit: Option<String>,
    /// The issues it closed.
    pub issues: Vec<ClosedIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosedIssue {
    /// `owner/repo` the issue is in.
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// Its kind labels, in [`KINDS`] order.
    pub kinds: Vec<String>,
}

/// The repository's `(host, owner/repo)`: `repo` (`owner/repo` or its URL), else the one
/// the profile's tracker uses.
pub fn target(profile: &Profile, repo: Option<&str>) -> Result<(String, String)> {
    match repo {
        Some(repo) => crate::github::parse_repo(repo, &crate::tracker::github_host(profile)?),
        None => {
            let config = TrackerConfig::load(&Slot::Main.path(profile))?.with_context(|| {
                format!(
                    "profile '{}' tracks no repository: name one with --repo owner/repo",
                    profile.name
                )
            })?;
            Ok((config.host, config.repo))
        }
    }
}

/// [`notes`] for `repo` (else the tracked repository) with the profile's GitHub sign-in.
pub async fn for_profile(
    profile: &Profile,
    repo: Option<&str>,
    since: Option<&str>,
) -> Result<ReleaseNotes> {
    let (api, slug) = signed_in(profile, repo)?;
    notes(&api, &slug, since).await
}

/// The profile's GitHub sign-in and the `owner/repo` of `repo` (else the tracked
/// repository), which must be on the host the profile is signed in to.
pub fn signed_in(profile: &Profile, repo: Option<&str>) -> Result<(GhApi, String)> {
    let (host, slug) = target(profile, repo)?;
    let creds = profile.github()?;
    if creds.host != host {
        bail!(
            "{slug} is on {host}, but profile '{}' is signed in to {}",
            profile.name,
            creds.host
        );
    }
    Ok((GhApi::new(creds), slug))
}

/// The pull requests merged into `slug`'s default branch since tag `since`, else since its
/// latest published release.
pub async fn notes(api: &dyn Api, slug: &str, since: Option<&str>) -> Result<ReleaseNotes> {
    Ok(batch(api, slug, since).await?.0)
}

pub(crate) async fn batch(
    api: &dyn Api,
    slug: &str,
    since: Option<&str>,
) -> Result<(ReleaseNotes, Signals)> {
    let (owner, name) = slug
        .split_once('/')
        .with_context(|| format!("{slug:?} isn't owner/repo"))?;
    let reply = api
        .graphql(REPO_QUERY, json!({ "owner": owner, "name": name }))
        .await?;
    let repository = &reply.data["repository"];
    if repository.is_null() {
        return Err(failure(&reply, || {
            format!("GitHub has no repository {slug}")
        }));
    }
    let repo = repository["nameWithOwner"]
        .as_str()
        .unwrap_or(slug)
        .to_owned();
    let branch = repository["defaultBranchRef"]["name"]
        .as_str()
        .with_context(|| format!("{repo} has no default branch"))?
        .to_owned();
    let (tag, commit) = match since {
        Some(since) => {
            let tag = tag_name(since)?;
            let commit = tag_commit(api, owner, name, &repo, &tag).await?;
            (tag, commit)
        }
        None => {
            let release = &repository["latestRelease"];
            let tag = release["tagName"].as_str().with_context(|| {
                format!("{repo} has no published release: name the last one with --since TAG")
            })?;
            let commit = commit_of(&release["tagCommit"])
                .with_context(|| format!("GitHub didn't say which commit release {tag} is"))?;
            (tag.to_owned(), commit)
        }
    };
    let (pulls, notes, mut signals) = merged_since(api, owner, name, &branch, &commit).await?;
    signals.node = repository["id"].as_str().map(str::to_owned);
    let notes = ReleaseNotes {
        repo,
        branch,
        since: tag,
        since_commit: commit.oid,
        groups: grouped(pulls),
        notes,
    };
    Ok((notes, signals))
}

/// A commit: its id and when it was committed.
struct Commit {
    oid: String,
    at: DateTime<FixedOffset>,
}

fn commit_of(v: &Value) -> Option<Commit> {
    Some(Commit {
        oid: v["oid"].as_str()?.to_owned(),
        at: DateTime::parse_from_rfc3339(v["committedDate"].as_str()?).ok()?,
    })
}

/// `since` as a tag's name (`v1.2.0` or `refs/tags/v1.2.0`).
fn tag_name(since: &str) -> Result<String> {
    let tag = since.trim();
    let tag = tag.strip_prefix("refs/tags/").unwrap_or(tag);
    if tag.is_empty()
        || tag.contains("..")
        || tag.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("{since:?} is not a tag name");
    }
    Ok(tag.to_owned())
}

async fn tag_commit(
    api: &dyn Api,
    owner: &str,
    name: &str,
    repo: &str,
    tag: &str,
) -> Result<Commit> {
    let reply = api
        .graphql(
            TAG_QUERY,
            json!({ "owner": owner, "name": name, "ref": format!("refs/tags/{tag}") }),
        )
        .await?;
    let repository = &reply.data["repository"];
    if repository.is_null() {
        return Err(failure(&reply, || {
            format!("GitHub has no repository {repo}")
        }));
    }
    let mut target = &repository["ref"]["target"];
    if target.is_null() {
        bail!("{repo} has no tag {tag}");
    }
    // An annotated tag points to its tag object, which points to the commit.
    for _ in 0..3 {
        if target["committedDate"].is_string() {
            return commit_of(target)
                .with_context(|| format!("GitHub didn't say when tag {tag}'s commit was made"));
        }
        target = &target["target"];
    }
    bail!("tag {tag} of {repo} doesn't point to a commit")
}

/// The pull requests merged into `branch` after `commit`, and what wasn't read.
async fn merged_since(
    api: &dyn Api,
    owner: &str,
    name: &str,
    branch: &str,
    commit: &Commit,
) -> Result<(Vec<PullRequest>, Vec<String>, Signals)> {
    let mut found: Vec<(DateTime<FixedOffset>, PullRequest)> = Vec::new();
    let mut signals = Signals::default();
    let mut after = Value::Null;
    for _ in 0..MAX_PAGES {
        let reply = api
            .graphql(
                PULLS_QUERY,
                json!({
                    "owner": owner,
                    "name": name,
                    "branch": branch,
                    "first": PAGE,
                    "issues": MAX_ISSUES,
                    "after": after,
                }),
            )
            .await?;
        let pulls = &reply.data["repository"]["pullRequests"];
        let Some(nodes) = pulls["nodes"].as_array() else {
            return Err(failure(&reply, || {
                format!("GitHub didn't list the pull requests merged into {branch}")
            }));
        };
        let mut older = false;
        for pr in nodes {
            // Pull requests come most recently updated first, and one is updated when it
            // is merged: once one was last updated before the commit, the rest were merged
            // before it too.
            if pr["updatedAt"]
                .as_str()
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .is_some_and(|at| at <= commit.at)
            {
                older = true;
            }
            let Some(merged) = pr["mergedAt"]
                .as_str()
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            else {
                continue;
            };
            if merged <= commit.at || pr["mergeCommit"]["oid"].as_str() == Some(commit.oid.as_str())
            {
                continue;
            }
            if let Some(pull) = pull_request(pr) {
                signals.observe(pr);
                if let Some(issues) = pr["closingIssuesReferences"]["nodes"].as_array() {
                    for issue in issues {
                        signals.observe(issue);
                    }
                }
                found.push((merged, pull));
            }
        }
        let next = pulls["pageInfo"]["endCursor"].clone();
        if older || pulls["pageInfo"]["hasNextPage"].as_bool() != Some(true) || next.is_null() {
            return Ok((in_merge_order(found), Vec::new(), signals));
        }
        after = next;
    }
    let read = MAX_PAGES as u64 * PAGE;
    Ok((
        in_merge_order(found),
        vec![format!(
            "only the {read} most recently updated merged pull requests were read: older ones \
             may be missing"
        )],
        signals,
    ))
}

fn in_merge_order(mut found: Vec<(DateTime<FixedOffset>, PullRequest)>) -> Vec<PullRequest> {
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.number.cmp(&b.1.number)));
    found.into_iter().map(|(_, pull)| pull).collect()
}

fn pull_request(pr: &Value) -> Option<PullRequest> {
    let issues: Vec<ClosedIssue> = pr["closingIssuesReferences"]["nodes"]
        .as_array()
        .map(|nodes| nodes.iter().filter_map(closed_issue).collect())
        .unwrap_or_default();
    Some(PullRequest {
        number: pr["number"].as_u64()?,
        title: pr["title"].as_str()?.to_owned(),
        url: pr["url"].as_str().unwrap_or_default().to_owned(),
        author: pr["author"]["login"].as_str().map(str::to_owned),
        merged_at: pr["mergedAt"].as_str()?.to_owned(),
        merge_commit: pr["mergeCommit"]["oid"].as_str().map(str::to_owned),
        issues,
    })
}

fn closed_issue(issue: &Value) -> Option<ClosedIssue> {
    let labels: Vec<&str> = issue["labels"]["nodes"]
        .as_array()
        .map(|nodes| nodes.iter().filter_map(|l| l["name"].as_str()).collect())
        .unwrap_or_default();
    let kinds = KINDS
        .iter()
        .filter(|(kind, _)| labels.iter().any(|l| l.eq_ignore_ascii_case(kind)))
        .map(|(kind, _)| (*kind).to_owned())
        .collect();
    Some(ClosedIssue {
        repo: issue["repository"]["nameWithOwner"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        number: issue["number"].as_u64()?,
        title: issue["title"].as_str()?.to_owned(),
        url: issue["url"].as_str().unwrap_or_default().to_owned(),
        kinds,
    })
}

/// The pull requests by the first kind (in [`KINDS`] order) their issues have, else Other.
fn grouped(pulls: Vec<PullRequest>) -> Vec<Group> {
    let mut groups: Vec<Group> = KINDS
        .iter()
        .chain([&OTHER])
        .map(|(kind, title)| Group {
            kind: (*kind).to_owned(),
            title: (*title).to_owned(),
            pull_requests: Vec::new(),
        })
        .collect();
    for pull in pulls {
        let index = KINDS
            .iter()
            .position(|(kind, _)| {
                pull.issues
                    .iter()
                    .any(|i| i.kinds.iter().any(|k| k == kind))
            })
            .unwrap_or(KINDS.len());
        groups[index].pull_requests.push(pull);
    }
    groups.retain(|g| !g.pull_requests.is_empty());
    groups
}

impl ReleaseNotes {
    /// The notes as Markdown: a section per group, a line per pull request and under it a
    /// line per issue it closed.
    pub fn markdown(&self) -> String {
        let mut out = format!("# Release notes for {} since {}\n\n", self.repo, self.since);
        let commit: String = self.since_commit.chars().take(7).collect();
        if self.groups.is_empty() {
            out += &format!(
                "No pull requests were merged into {} since {} (commit {commit}).\n",
                self.branch, self.since
            );
        } else {
            out += &format!(
                "Pull requests merged into {} since {} (commit {commit}).\n",
                self.branch, self.since
            );
        }
        for group in &self.groups {
            out += &format!("\n## {}\n\n", group.title);
            for pr in &group.pull_requests {
                out += &format!("- {} (#{})", pr.title, pr.number);
                if let Some(author) = &pr.author {
                    out += &format!(" by @{author}");
                }
                out += "\n";
                for issue in &pr.issues {
                    let number = if issue.repo.eq_ignore_ascii_case(&self.repo) {
                        format!("#{}", issue.number)
                    } else {
                        format!("{}#{}", issue.repo, issue.number)
                    };
                    out += &format!("  - closes {number}: {}", issue.title);
                    if !issue.kinds.is_empty() {
                        out += &format!(" ({})", issue.kinds.join(", "));
                    }
                    out += "\n";
                }
            }
        }
        for note in &self.notes {
            out += &format!("\n_Note: {note}._\n");
        }
        out
    }
}

/// GitHub's error, else `otherwise`.
pub(crate) fn failure(reply: &Reply, otherwise: impl FnOnce() -> String) -> anyhow::Error {
    anyhow!(
        "{}",
        reply
            .errors
            .first()
            .map(|e| e.message.clone())
            .unwrap_or_else(otherwise)
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;

    type Answer = Box<dyn Fn(&str, &Value) -> Value + Send + Sync>;

    /// GitHub answering each query with `answer(query, variables)`, keeping what was asked.
    struct Fake {
        answer: Answer,
        asked: Mutex<Vec<(String, Value)>>,
    }

    impl Fake {
        fn new(answer: impl Fn(&str, &Value) -> Value + Send + Sync + 'static) -> Self {
            Self {
                answer: Box::new(answer),
                asked: Mutex::new(Vec::new()),
            }
        }

        fn asked(&self, query: &str) -> Vec<Value> {
            let start = format!("query {query}(");
            self.asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(q, _)| q.starts_with(start.as_str()))
                .map(|(_, v)| v.clone())
                .collect()
        }
    }

    #[async_trait]
    impl Api for Fake {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            let answer = (self.answer)(query, &variables);
            self.asked
                .lock()
                .unwrap()
                .push((query.to_owned(), variables));
            Ok(Reply::from_value(answer))
        }
    }

    fn repo(release: Value) -> Value {
        json!({ "data": { "repository": {
            "nameWithOwner": "acme/shop",
            "defaultBranchRef": { "name": "main" },
            "latestRelease": release,
        } } })
    }

    fn issue(repo: &str, number: u64, title: &str, labels: &[&str]) -> Value {
        let labels: Vec<Value> = labels.iter().map(|l| json!({ "name": l })).collect();
        json!({
            "number": number,
            "title": title,
            "url": format!("https://github.com/{repo}/issues/{number}"),
            "repository": { "nameWithOwner": repo },
            "labels": { "nodes": labels },
        })
    }

    fn pull(
        number: u64,
        author: Option<&str>,
        merged: &str,
        updated: &str,
        issues: &[Value],
    ) -> Value {
        json!({
            "number": number,
            "title": format!("Pull request {number}"),
            "url": format!("https://github.com/acme/shop/pull/{number}"),
            "mergedAt": merged,
            "updatedAt": updated,
            "author": author.map(|login| json!({ "login": login })),
            "mergeCommit": { "oid": format!("merge{number}") },
            "closingIssuesReferences": { "nodes": issues },
        })
    }

    fn page(nodes: &[Value], next: Option<&str>) -> Value {
        json!({ "data": { "repository": { "pullRequests": {
            "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
            "nodes": nodes,
        } } } })
    }

    #[tokio::test]
    async fn notes_list_pull_requests_merged_since_the_latest_release_grouped_by_issue_kind() {
        let github = Fake::new(|query, vars| {
            if query.starts_with("query ReleaseRepo(") {
                // 10:00 UTC, said with an offset as Git timestamps can be.
                return repo(json!({
                    "tagName": "v1.0.0",
                    "tagCommit": { "oid": "abcdef1234567", "committedDate": "2026-03-01T12:00:00+02:00" },
                }));
            }
            match vars["after"].as_str() {
                None => page(
                    &[
                        pull(
                            20,
                            Some("alice"),
                            "2026-03-09T00:00:00Z",
                            "2026-03-10T00:00:00Z",
                            &[
                                issue("acme/shop", 11, "Orders fail to load", &["bug"]),
                                issue("acme/shop", 10, "Export orders", &["Feature", "ui"]),
                            ],
                        ),
                        pull(
                            21,
                            None,
                            "2026-03-05T00:00:00Z",
                            "2026-03-06T00:00:00Z",
                            &[issue("acme/lib", 5, "Crash on empty cart", &["bug"])],
                        ),
                        pull(
                            22,
                            Some("bob"),
                            "2026-03-04T00:00:00Z",
                            "2026-03-04T00:00:00Z",
                            &[issue("acme/shop", 12, "Why so slow?", &["question"])],
                        ),
                    ],
                    Some("c1"),
                ),
                Some("c1") => page(
                    &[
                        // Merged after the release's commit, though earlier in the day
                        // than its local time says.
                        pull(
                            23,
                            Some("carol"),
                            "2026-03-01T11:00:00Z",
                            "2026-03-03T00:00:00Z",
                            &[],
                        ),
                        // Merged before it: in the release.
                        pull(
                            19,
                            Some("dan"),
                            "2026-03-01T09:00:00Z",
                            "2026-03-02T00:00:00Z",
                            &[],
                        ),
                        pull(
                            18,
                            Some("dan"),
                            "2026-02-20T00:00:00Z",
                            "2026-02-28T00:00:00Z",
                            &[],
                        ),
                    ],
                    Some("c2"),
                ),
                Some(other) => panic!("read past the release: after {other}"),
            }
        });

        let notes = notes(&github, "acme/shop", None).await.unwrap();

        assert_eq!(
            github.asked("MergedPulls")[0]["branch"],
            "main",
            "into the default branch"
        );
        assert_eq!(
            github.asked("MergedPulls").len(),
            2,
            "stops at older pull requests"
        );
        assert!(
            github.asked("ReleaseTag").is_empty(),
            "the latest release's tag"
        );
        assert_eq!(
            (notes.since.as_str(), notes.since_commit.as_str()),
            ("v1.0.0", "abcdef1234567")
        );
        let groups: Vec<(&str, Vec<u64>)> = notes
            .groups
            .iter()
            .map(|g| {
                (
                    g.kind.as_str(),
                    g.pull_requests.iter().map(|p| p.number).collect(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            [
                ("feature", vec![20]),
                ("bug", vec![21]),
                ("other", vec![23, 22])
            ]
        );
        let markdown = notes.markdown();
        for line in [
            "# Release notes for acme/shop since v1.0.0\n",
            "Pull requests merged into main since v1.0.0 (commit abcdef1).",
            "## Features\n\n- Pull request 20 (#20) by @alice\n  - closes #11: Orders fail to load (bug)\n  - closes #10: Export orders (feature)\n",
            "## Bug fixes\n\n- Pull request 21 (#21)\n  - closes acme/lib#5: Crash on empty cart (bug)\n",
            "## Other\n\n- Pull request 23 (#23) by @carol\n- Pull request 22 (#22) by @bob\n  - closes #12: Why so slow?\n",
        ] {
            assert!(markdown.contains(line), "{line:?} in:\n{markdown}");
        }
        assert!(!markdown.contains("Enhancements") && !markdown.contains("#19"));
        let json = serde_json::to_value(&notes).unwrap();
        assert_eq!(json["groups"][0]["title"], "Features");
        assert_eq!(json["groups"][0]["pull_requests"][0]["author"], "alice");
        assert_eq!(
            json["groups"][0]["pull_requests"][0]["issues"][1],
            json!({
                "repo": "acme/shop",
                "number": 10,
                "title": "Export orders",
                "url": "https://github.com/acme/shop/issues/10",
                "kinds": ["feature"],
            })
        );
        assert!(json["groups"][1]["pull_requests"][0]["author"].is_null());
    }

    #[tokio::test]
    async fn notes_since_a_named_tag_start_at_its_commit_through_an_annotated_tag() {
        let github = Fake::new(|query, _| {
            if query.starts_with("query ReleaseRepo(") {
                return repo(json!({
                    "tagName": "v2.0.0",
                    "tagCommit": { "oid": "newer", "committedDate": "2026-06-01T00:00:00Z" },
                }));
            }
            if query.starts_with("query ReleaseTag(") {
                return json!({ "data": { "repository": { "ref": { "target": {
                    "oid": "tagobject",
                    "target": { "oid": "merge30", "committedDate": "2026-04-01T00:00:00Z" },
                } } } } });
            }
            page(
                &[
                    // The tag's own commit, merged a second after it was committed.
                    pull(
                        30,
                        Some("alice"),
                        "2026-04-01T00:00:01Z",
                        "2026-04-02T00:00:00Z",
                        &[],
                    ),
                    pull(
                        29,
                        Some("alice"),
                        "2026-03-01T00:00:00Z",
                        "2026-03-02T00:00:00Z",
                        &[],
                    ),
                ],
                None,
            )
        });

        let notes = notes(&github, "acme/shop", Some("refs/tags/v1.5.0"))
            .await
            .unwrap();

        assert_eq!(github.asked("ReleaseTag")[0]["ref"], "refs/tags/v1.5.0");
        assert_eq!(
            (notes.since.as_str(), notes.since_commit.as_str()),
            ("v1.5.0", "merge30")
        );
        assert!(notes.groups.is_empty(), "{:?}", notes.groups);
        assert!(
            notes
                .markdown()
                .contains("No pull requests were merged into main since v1.5.0 (commit merge30).")
        );
    }

    #[tokio::test]
    async fn notes_say_what_is_missing_a_release_a_tag_or_the_repository() {
        let no_release = Fake::new(|_, _| repo(Value::Null));
        let err = notes(&no_release, "acme/shop", None).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "acme/shop has no published release: name the last one with --since TAG"
        );

        let no_tag = Fake::new(|query, _| {
            if query.starts_with("query ReleaseTag(") {
                json!({ "data": { "repository": { "ref": null } } })
            } else {
                repo(Value::Null)
            }
        });
        let err = notes(&no_tag, "acme/shop", Some("v9")).await.unwrap_err();
        assert_eq!(err.to_string(), "acme/shop has no tag v9");
        let err = notes(&no_tag, "acme/shop", Some("v1 v2"))
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "\"v1 v2\" is not a tag name");

        let no_repo = Fake::new(|_, _| {
            json!({ "data": { "repository": null }, "errors": [
                { "type": "NOT_FOUND", "message": "Could not resolve to a Repository with the name 'acme/gone'." }
            ] })
        });
        let err = notes(&no_repo, "acme/gone", None).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "Could not resolve to a Repository with the name 'acme/gone'."
        );
    }

    #[test]
    fn release_notes_default_to_the_repository_the_profile_tracks() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        let err = target(&profile, None).unwrap_err();
        assert_eq!(
            err.to_string(),
            "profile 'boss' tracks no repository: name one with --repo owner/repo"
        );
        TrackerConfig {
            repo: "acme/shop".into(),
            host: "github.example.com".into(),
            project: None,
            open_runs: Vec::new(),
            accepted_reopens: Default::default(),
            hide_plan_details: false,
            new_issues: Default::default(),
        }
        .save(&Slot::Main.path(&profile))
        .unwrap();
        assert_eq!(
            target(&profile, None).unwrap(),
            ("github.example.com".to_owned(), "acme/shop".to_owned())
        );
    }
}
