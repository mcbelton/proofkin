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
//!
//! The owner can also prepare the notes of one version ([`set`], [`kept`], [`clear`]): the
//! boss keeps them for the linked repository, and its automatic release of that version
//! publishes them as written, then the merged pull requests they don't name ([`completed`]).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::github::Repo;
use crate::profile::Profile;
use crate::repo_lessons::release_auto::owners_own;
use crate::store::{FileLock, write_atomic};
use crate::tracker::{Api, GhApi, Reply, Slot, TrackerConfig};
use crate::upgrade::Version;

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
/// The most characters of the notes prepared for a version: a GitHub release takes
/// [`MAX_BODY`], and the pull requests they don't name are listed after them.
pub const MAX_PREPARED: usize = 100_000;
/// The most characters GitHub takes as a release's notes.
const MAX_BODY: usize = 125_000;
/// The profile's folder of prepared notes, a file for each linked repository.
const PREPARED_DIR: &str = "release-notes";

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
    let mut unread = 0;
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
                unread += 1;
                continue;
            };
            if merged <= commit.at || pr["mergeCommit"]["oid"].as_str() == Some(commit.oid.as_str())
            {
                continue;
            }
            let Some(pull) = pull_request(pr) else {
                unread += 1;
                continue;
            };
            // One updated while the pages are read can come again.
            if found.iter().any(|(_, seen)| seen.number == pull.number) {
                continue;
            }
            signals.observe(pr);
            if let Some(issues) = pr["closingIssuesReferences"]["nodes"].as_array() {
                for issue in issues {
                    signals.observe(issue);
                }
            }
            found.push((merged, pull));
        }
        let more = pulls["pageInfo"]["hasNextPage"].as_bool();
        let next = pulls["pageInfo"]["endCursor"].clone();
        let last = older || more == Some(false);
        if last || more.is_none() || next.is_null() {
            let mut missing = Vec::new();
            if unread > 0 {
                missing.push(format!(
                    "GitHub's answer for {unread} merged pull requests couldn't be read"
                ));
            }
            if !last {
                missing.push(
                    "GitHub didn't say where the next merged pull requests are: older ones may \
                     be missing"
                        .into(),
                );
            }
            return Ok((in_merge_order(found), missing, signals));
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

/// The notes its owner prepared for a linked repository's releases.
#[derive(Serialize, Deserialize)]
struct Prepared {
    /// `host/owner/name`: a folder linked again to another repository starts over.
    repository: String,
    /// By version, `vX.Y.Z`.
    versions: BTreeMap<String, String>,
}

impl Prepared {
    fn path(profile_dir: &Path, repo: &Repo) -> Result<PathBuf> {
        crate::profile::validate_name(&repo.name).context("invalid folder name")?;
        let file = format!("{}.json", repo.name);
        Ok(profile_dir.join(PREPARED_DIR).join(file))
    }

    fn read(profile_dir: &Path, repo: &Repo) -> Result<Self> {
        let path = Self::path(profile_dir, repo)?;
        let repository = format!("{}/{}", repo.host, repo.slug).to_ascii_lowercase();
        let kept: Option<Self> = match std::fs::read(&path) {
            Ok(bytes) => Some(
                serde_json::from_slice(&bytes)
                    .with_context(|| format!("reading {}", path.display()))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        Ok(kept
            .filter(|kept| kept.repository == repository)
            .unwrap_or(Self {
                repository,
                versions: BTreeMap::new(),
            }))
    }

    fn update<T>(profile_dir: &Path, repo: &Repo, edit: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let path = Self::path(profile_dir, repo)?;
        let _lock = FileLock::acquire(&path)?;
        let mut kept = Self::read(profile_dir, repo)?;
        let result = edit(&mut kept);
        write_atomic(&path, &serde_json::to_vec_pretty(&kept)?)?;
        Ok(result)
    }
}

/// `version` as its release's tag, `vX.Y.Z`.
pub fn version_tag(version: &str) -> Result<String> {
    Ok(format!("v{}", version.parse::<Version>()?))
}

/// The notes in `file`: UTF-8 text that isn't empty and has at most [`MAX_PREPARED`] characters.
fn prepared_file(file: &Path) -> Result<String> {
    let name = file.display();
    let opened = std::fs::File::open(file).with_context(|| format!("reading {name}"))?;
    let metadata = opened.metadata();
    let metadata = metadata.with_context(|| format!("reading {name}"))?;
    ensure!(metadata.is_file(), "{name} isn't a file");
    let too_long = || {
        anyhow!(
            "the notes in {name} are too long: a version's notes may have at most {MAX_PREPARED} \
             characters, so that they and the list of pull requests fit in a GitHub release"
        )
    };
    // A character has at most four bytes, and the file may start with a byte order mark.
    let most = MAX_PREPARED as u64 * 4 + 3;
    let mut bytes = Vec::new();
    let read = opened.take(most + 1).read_to_end(&mut bytes);
    read.with_context(|| format!("reading {name}"))?;
    if bytes.len() as u64 > most {
        return Err(too_long());
    }
    let text = String::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
        .with_context(|| format!("{name} isn't a text file: save the notes as UTF-8 text"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    ensure!(!text.trim().is_empty(), "the notes in {name} are empty");
    if text.chars().count() > MAX_PREPARED {
        return Err(too_long());
    }
    Ok(text.to_owned())
}

/// Keeps the text of `file` as the notes of `repo`'s release `version`, as its owner asked at
/// this machine: whether it replaced others.
pub fn set(profile: &Profile, repo: &Repo, version: &str, file: &Path) -> Result<bool> {
    owners_own("set a release's notes")?;
    keep(&profile.dir, repo, version, file)
}

/// [`set`] once the caller is known to be the owner.
pub(crate) fn keep(profile_dir: &Path, repo: &Repo, version: &str, file: &Path) -> Result<bool> {
    let tag = version_tag(version)?;
    let text = prepared_file(file)?;
    let replaced = Prepared::update(profile_dir, repo, |kept| kept.versions.insert(tag, text))?;
    Ok(replaced.is_some())
}

/// Removes the notes of `repo`'s release `version`, as its owner asked at this machine: whether
/// there were any.
pub fn clear(profile: &Profile, repo: &Repo, version: &str) -> Result<bool> {
    owners_own("clear a release's notes")?;
    forget(&profile.dir, repo, version)
}

/// [`clear`] once the caller is known to be the owner.
fn forget(profile_dir: &Path, repo: &Repo, version: &str) -> Result<bool> {
    let tag = version_tag(version)?;
    let removed = Prepared::update(profile_dir, repo, |kept| kept.versions.remove(&tag))?;
    Ok(removed.is_some())
}

/// The notes kept for exactly `repo`'s release `version`. Fails when they can't be read, which
/// doesn't mean that there are none.
pub fn kept(profile_dir: &Path, repo: &Repo, version: &str) -> Result<Option<String>> {
    let tag = version_tag(version)?;
    Ok(Prepared::read(profile_dir, repo)?.versions.remove(&tag))
}

/// Keeps the notes of `repo`'s release `from`, which stays unpublished, also for `to`, which takes
/// its place: whether it did. Notes kept for `to` itself stay as they are.
pub(crate) fn carry_over(profile_dir: &Path, repo: &Repo, from: &str, to: &str) -> Result<bool> {
    let (from, to) = (version_tag(from)?, version_tag(to)?);
    let due = |kept: &Prepared| {
        let text = kept.versions.get(&from)?;
        (!kept.versions.contains_key(&to)).then(|| text.clone())
    };
    if due(&Prepared::read(profile_dir, repo)?).is_none() {
        return Ok(false);
    }
    Prepared::update(profile_dir, repo, |kept| match due(kept) {
        Some(text) => kept.versions.insert(to.clone(), text).is_none(),
        None => false,
    })
}

/// The prepared `text` as it is published: as written, then a list of the pull requests of
/// `groups` that it doesn't name, whose titles are escaped already. Fails when GitHub wouldn't
/// take it all.
pub(crate) fn completed(text: &str, slug: &str, groups: &[Group]) -> Result<String> {
    let named = named(text, slug);
    let mut others: Vec<&PullRequest> = groups
        .iter()
        .flat_map(|group| &group.pull_requests)
        .filter(|pull| !named.contains(&pull.number))
        .collect();
    others.sort_by_key(|pull| {
        (
            DateTime::parse_from_rfc3339(&pull.merged_at).ok(),
            pull.number,
        )
    });
    let mut out = text.to_owned();
    if !others.is_empty() {
        out += if text.ends_with('\n') { "\n" } else { "\n\n" };
        out += "## Other merged pull requests\n\n";
    }
    for pull in &others {
        let number = pull.number;
        out += &format!(
            "- {} ([#{number}](https://github.com/{slug}/pull/{number}))\n",
            pull.title
        );
    }
    let chars = out.chars().count();
    ensure!(
        chars <= MAX_BODY,
        "the prepared release notes and the {} merged pull requests they don't name have {chars} \
         characters, but a GitHub release takes at most {MAX_BODY}: set shorter notes",
        others.len()
    );
    Ok(out)
}

/// The number at the start of `text`, when no other letter or digit follows it.
fn leading_number(text: &str) -> Option<(u64, &str)> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, rest) = text.split_at(end);
    let ends = !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
    (ends && !digits.starts_with('0'))
        .then(|| digits.parse().ok())
        .flatten()
        .map(|number| (number, rest))
}

/// The pull requests of `slug` that `text` names: by number (`#12`, `owner/repo#12`) or by link.
fn named(text: &str, slug: &str) -> BTreeSet<u64> {
    let text = text.to_ascii_lowercase();
    let slug = slug.to_ascii_lowercase();
    let mut found = BTreeSet::new();
    for (at, _) in text.match_indices('#') {
        if let Some((number, rest)) = leading_number(&text[at + 1..])
            && in_repository(&text[..at], &slug)
            && !links_elsewhere(rest, &slug)
        {
            found.insert(number);
        }
    }
    let site = "github.com/";
    for (at, _) in text.match_indices(site) {
        let before = text[..at].strip_suffix("www.").unwrap_or(&text[..at]);
        let own_host = !before.ends_with(|c: char| c.is_ascii_alphanumeric() || ".-_@".contains(c));
        // An issue's address with a pull request's number opens the pull request.
        let number = text[at + site.len()..]
            .strip_prefix(slug.as_str())
            .and_then(|path| {
                path.strip_prefix("/pull/")
                    .or_else(|| path.strip_prefix("/issues/"))
            })
            .and_then(leading_number);
        if let Some((number, _)) = number.filter(|_| own_host) {
            found.insert(number);
        }
    }
    found
}

/// Whether a `#12` after `before` is a number of repository `slug`, not of another one
/// (`other/repo#12`), nor part of an address or of an HTML entity.
fn in_repository(before: &str, slug: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
    let word = &before[before.trim_end_matches(part).len()..];
    if word == slug {
        return true;
    }
    !before.ends_with(|c: char| c.is_ascii_alphanumeric() || "_&#=?".contains(c))
        && !word.trim_matches('/').contains('/')
        && !word.contains("//")
}

/// Whether a number followed by `rest` is the text of a link to another repository on GitHub:
/// `[#12](https://github.com/other/repo/pull/12)`.
fn links_elsewhere(rest: &str, slug: &str) -> bool {
    rest.strip_prefix("](https://github.com/")
        .is_some_and(|path| {
            path.strip_prefix(slug)
                .is_none_or(|path| !path.starts_with(['/', ')', '#', '?']))
        })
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
    #[tokio::test]
    async fn notes_read_every_page_once_and_say_when_a_page_or_a_pull_request_is_missing() {
        let at = |day: u64| format!("2026-03-{day:02}T00:00:00Z");
        let read = async |second: Value| {
            let github = Fake::new(move |query, vars| {
                if query.starts_with("query ReleaseRepo(") {
                    return repo(json!({
                        "tagName": "v1.0.0",
                        "tagCommit": { "oid": "old", "committedDate": at(1) },
                    }));
                }
                match vars["after"].as_str() {
                    None => page(
                        &[
                            pull(12, None, &at(9), &at(9), &[]),
                            pull(11, None, &at(8), &at(8), &[]),
                        ],
                        Some("c1"),
                    ),
                    Some("c1") => second.clone(),
                    Some(other) => panic!("read after {other}"),
                }
            });
            let notes = notes(&github, "acme/shop", None).await.unwrap();
            let numbers: Vec<u64> = notes
                .groups
                .iter()
                .flat_map(|g| g.pull_requests.iter().map(|p| p.number))
                .collect();
            (numbers, notes.notes.join("; "))
        };
        let more = [
            pull(11, None, &at(8), &at(8), &[]),
            pull(10, None, &at(7), &at(7), &[]),
        ];
        assert_eq!(
            read(page(&more, None)).await,
            (vec![10, 11, 12], String::new())
        );
        let mut cut = page(&more, Some("c2"));
        cut["data"]["repository"]["pullRequests"]["pageInfo"]["endCursor"] = Value::Null;
        let (numbers, missing) = read(cut).await;
        assert_eq!(numbers, [10, 11, 12]);
        assert!(missing.contains("next merged pull requests"), "{missing}");
        let (_, missing) = read(page(&[Value::Null, more[1].clone()], None)).await;
        assert!(
            missing.contains("1 merged pull requests couldn't be read"),
            "{missing}"
        );
    }

    fn linked(slug: &str) -> Repo {
        Repo {
            name: "app".into(),
            slug: slug.into(),
            host: "github.com".into(),
            branch: "main".into(),
            path: "app".into(),
        }
    }

    #[test]
    fn prepared_notes_are_kept_replaced_and_cleared_by_version_and_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, file) = (tmp.path().join("boss"), tmp.path().join("notes.md"));
        let repo = linked("acme/shop");
        let set = |version: &str, text: &str| {
            std::fs::write(&file, text).unwrap();
            keep(&dir, &repo, version, &file).unwrap()
        };
        let shown = |repo: &Repo, version: &str| kept(&dir, repo, version).unwrap();
        assert_eq!(shown(&repo, "v1.2.4"), None);
        assert!(!set("v1.2.4", "\u{feff}# First\n"));
        assert!(!set("1.2.5", "Next"));
        assert!(set("1.2.4", "# Second\n"), "it says that it replaced some");
        // The file was read once.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(shown(&repo, "1.2.4").as_deref(), Some("# Second\n"));
        assert_eq!(shown(&repo, "v1.2.5").as_deref(), Some("Next"));
        assert_eq!(
            shown(&linked("ACME/Shop"), "v1.2.5").as_deref(),
            Some("Next")
        );
        assert_eq!(shown(&linked("acme/other"), "v1.2.4"), None);

        assert!(forget(&dir, &repo, "v1.2.4").unwrap());
        assert!(!forget(&dir, &repo, "v1.2.4").unwrap());
        assert_eq!(shown(&repo, "v1.2.4"), None);
        assert_eq!(shown(&repo, "v1.2.5").as_deref(), Some("Next"));

        std::fs::write(Prepared::path(&dir, &repo).unwrap(), "{}").unwrap();
        let unread = kept(&dir, &repo, "v1.2.5").unwrap_err();
        assert!(unread.to_string().contains("app.json"), "{unread}");
    }

    #[test]
    fn prepared_notes_are_text_within_the_limit_for_a_valid_version() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("notes.md");
        let repo = linked("acme/shop");
        let set = |version: &str, bytes: &[u8]| {
            std::fs::write(&file, bytes).unwrap();
            keep(tmp.path(), &repo, version, &file).map_err(|e| format!("{e:#}"))
        };
        let longest = "é".repeat(MAX_PREPARED);
        assert_eq!(set("v1.2.4", longest.as_bytes()), Ok(false));
        let over = format!("{longest}é");
        let far_over = vec![b'a'; MAX_PREPARED * 5];
        for (version, bytes, why) in [
            ("v1.2.4", over.as_bytes(), "at most 100000 characters"),
            ("v1.2.4", &far_over, "at most 100000 characters"),
            ("v1.2.4", b" \r\n\t", "are empty"),
            ("v1.2.4", b"", "are empty"),
            ("v1.2.4", b"\xff\xfeN\0", "isn't a text file"),
            ("v1.2.4", b"N\0", "isn't a text file"),
            ("v1.2", b"Notes", "invalid release version"),
            ("../v1.2.4", b"Notes", "invalid release version"),
            ("v1.2.4-rc.1", b"Notes", "invalid release version"),
        ] {
            let refused = set(version, bytes).unwrap_err();
            assert!(refused.contains(why), "{version}: {refused}");
        }
        assert!(keep(tmp.path(), &repo, "v1.2.4", tmp.path()).is_err());
        let gone = tmp.path().join("gone.md");
        assert!(keep(tmp.path(), &repo, "v1.2.4", &gone).is_err());
        let still = kept(tmp.path(), &repo, "v1.2.4").unwrap();
        assert_eq!(still, Some(longest), "a refusal changes nothing");
    }

    #[test]
    fn notes_name_a_pull_request_by_its_own_number_or_link_only() {
        for text in [
            "#12",
            "Faster (#12).",
            "#11/#12, #13",
            "**#12**",
            "acme/shop#12",
            "See Acme/Shop#12",
            "[#12](https://github.com/acme/shop/pull/12)",
            "[#12](https://example.com/why)",
            "[faster](https://github.com/Acme/Shop/pull/12/files)",
            "https://www.github.com/acme/shop/pull/12#issuecomment-1",
            "<https://github.com/acme/shop/issues/12>",
        ] {
            assert!(named(text, "acme/shop").contains(&12), "{text}");
        }
        for text in [
            "",
            "12",
            "#123 and #112",
            "#12a",
            "#012",
            "&#12;",
            "acme/lib#12",
            "acme/shop-lib#12",
            "my-acme/shop#12",
            "https://example.com/page#12",
            "https://example.com/page/#12",
            "[#12](https://github.com/acme/lib/pull/12)",
            "[#12](https://github.com/acme/shop-lib/pull/12)",
            "https://github.com/acme/shop/pull/123",
            "https://github.com/acme/lib/pull/12",
            "https://github.com/acme/shop/commit/12",
            "https://notgithub.com/acme/shop/pull/12",
            "https://evil.github.com/acme/shop/pull/12",
        ] {
            assert!(!named(text, "acme/shop").contains(&12), "{text}");
        }
    }

    #[test]
    fn prepared_notes_and_their_list_fit_in_a_github_release() {
        let pulls = |count: u64| {
            let nodes = (1..=count).map(|n| {
                let mut pull = pull(n, None, "2026-03-01T00:00:00Z", "", &[]);
                pull["title"] = json!("t".repeat(200));
                pull_request(&pull).unwrap()
            });
            grouped(nodes.collect())
        };
        let text = "n".repeat(MAX_PREPARED);
        let fits = completed(&text, "acme/shop", &pulls(90)).unwrap();
        assert!(fits.chars().count() <= MAX_BODY);
        let why = completed(&text, "acme/shop", &pulls(200)).unwrap_err();
        let why = why.to_string();
        assert!(why.contains("at most 125000"), "{why}");
    }

    /// The command alone keeps them: neither a peer's message nor a plan has a way to say so.
    #[test]
    fn a_peers_message_or_a_plan_cannot_set_or_clear_prepared_notes() {
        use crate::plan::Plan;
        use crate::protocol::Message;

        for kind in ["release_notes", "release_notes_set", "release_notes_clear"] {
            let sent = json!({ "type": kind, "repo": "acme/shop", "version": "v1.2.4",
                "notes": "A peer's" });
            let read: Message = serde_json::from_value(sent).unwrap();
            assert_eq!(read, Message::Unknown, "{kind}");
        }
        let control = json!({ "type": "control_request", "request_id": 1, "state": "online",
            "now": true, "repo": "acme/shop", "version": "v1.2.4", "release_notes": "A peer's" });
        let read: Message = serde_json::from_value(control).unwrap();
        let read = serde_json::to_string(&read).unwrap();
        assert!(!read.contains("A peer's"), "{read}");

        let plan = "write @alice Write the notes";
        assert!(Plan::parse(plan).is_ok());
        for header in ["release-notes: v1.2.4 A plan's", "release_notes: v1.2.4"] {
            assert!(
                Plan::parse(&format!("{header}\n{plan}")).is_err(),
                "{header}"
            );
        }
        for step in ["n release-notes v1.2.4", "n release notes set v1.2.4"] {
            assert!(Plan::parse(&format!("{plan}\n{step}")).is_err(), "{step}");
        }
    }
}
