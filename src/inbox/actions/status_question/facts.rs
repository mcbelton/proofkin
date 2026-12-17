//! What the hosts say of what a status question asks about (see [`super::StatusQuestion`]):
//! an issue's state, a pull request's, its checks and the release it shipped in, a release's,
//! and a work item's state in Azure Boards, each read with its repository's account and told
//! in Proofkin's own words, never in the host's text, such as a title. Where a read fails, or
//! Proofkin doesn't read such a thing yet, what it tells says that it doesn't know.

use serde_json::Value;

use crate::inbox::WorkItems;
use crate::inbox::actions::act::{Checks, Repository};
use crate::inbox::actions::builtin::About;

/// The most releases of a repository it lists, newest first: a page of GitHub's list.
const MAX_RELEASES_LISTED: usize = 30;
/// The most releases it asks GitHub whether a merged pull request is in, oldest first.
const MAX_COMPARES: usize = 5;
/// The longest tag or work item state it tells, in characters.
const MAX_NAME_CHARS: usize = 100;

/// What Proofkin tells of one thing: its sentences, and whether something of it isn't known.
#[derive(Debug, Default)]
pub(super) struct Told {
    pub(super) said: Vec<String>,
    pub(super) unknown: bool,
}

impl Told {
    /// That `said` is known.
    pub(super) fn known(said: impl Into<String>) -> Self {
        Self {
            said: vec![said.into()],
            unknown: false,
        }
    }

    /// That `said`, which says what isn't known.
    pub(super) fn unknown(said: impl Into<String>) -> Self {
        Self {
            said: vec![said.into()],
            unknown: true,
        }
    }

    /// Adds `other`'s sentences.
    pub(super) fn and(mut self, other: Self) -> Self {
        self.said.extend(other.said);
        self.unknown |= other.unknown;
        self
    }
}

/// The connected repository `repo` (`host/slug`), reached with its account just now (see
/// [`Repository::reached`]); or that Proofkin can't read there now.
async fn reach(about: &About<'_>, repo: &str) -> Result<Repository, Told> {
    Repository::reached(about.profile, about.gh, about.az, about.store, repo)
        .await
        .map_err(|_| Told::unknown(format!("Proofkin can't read {repo} now.")))
}

/// Whether GitHub's refusal `why` (see [`Repository::github_read`]) says the thing isn't there.
fn not_found(why: &str) -> bool {
    why.ends_with("(HTTP 404)") || why.ends_with("(HTTP 410)")
}

/// The day of GitHub's time `at` (`2026-12-01T09:00:00Z`), if it is one.
fn day(at: &Value) -> Option<&str> {
    let at = at.as_str()?;
    let day = at.get(..10)?;
    let shape = day.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    shape.then_some(day)
}

/// " on 2026-12-01", for the day of `at`; nothing when it has none.
fn on(at: &Value) -> String {
    day(at).map(|day| format!(" on {day}")).unwrap_or_default()
}

/// Whether `name`, a tag or a state a host gave, can go in an answer in backticks and in an
/// endpoint's path: one short word of letters, digits, dots, dashes and underscores.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_CHARS
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Whether `sha` is a commit's ID.
fn commit_ok(sha: &str) -> bool {
    (7..=64).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `said`, a sentence: its first letter capital, with a full stop.
fn sentence(said: &str) -> String {
    let mut chars = said.trim().trim_end_matches('.').chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// What GitHub says of issue `number` of `repo` (`host/slug`): open, or closed and how; a pull
/// request's, when the number is one's (see [`pull`]).
pub(super) async fn issue(about: &About<'_>, repo: &str, number: u64) -> Result<Told, String> {
    let repository = match reach(about, repo).await {
        Ok(repository) => repository,
        Err(told) => return Ok(told),
    };
    if !repository.on_github() {
        return Ok(Told::unknown("Azure Repos has no issues to read it in."));
    }
    let slug = &repository.repo().slug;
    let Ok(issue) = repository
        .github_read(&format!("repos/{slug}/issues/{number}"))
        .await?
    else {
        return Ok(Told::unknown("GitHub didn't show it to Proofkin."));
    };
    if issue["pull_request"].is_object() {
        return pull_in(&repository, number).await;
    }
    let closed = on(&issue["closed_at"]);
    Ok(match issue["state"].as_str() {
        Some("open") => Told::known("It is open."),
        Some("closed") => match issue["state_reason"].as_str() {
            Some("completed") => Told::known(format!("It was closed as done{closed}.")),
            Some("not_planned") => Told::known(format!("It was closed as not planned{closed}.")),
            _ => Told::known(format!("It was closed{closed}.")),
        },
        _ => Told::unknown("GitHub didn't say whether it is open."),
    })
}

/// What its host says of pull request `number` of `repo` (`host/slug`) (see [`pull_in`]).
pub(super) async fn pull(about: &About<'_>, repo: &str, number: u64) -> Result<Told, String> {
    match reach(about, repo).await {
        Ok(repository) => pull_in(&repository, number).await,
        Err(told) => Ok(told),
    }
}

/// What GitHub says of pull request `number` of `repository`: open, as a draft or not, merged
/// and when, or closed without being merged; how its checks stand on its head, unless it
/// closed unmerged; and once merged, the release it shipped in (see [`shipped`]).
async fn pull_in(repository: &Repository, number: u64) -> Result<Told, String> {
    if !repository.on_github() {
        return Ok(Told::unknown(
            "Proofkin doesn't read pull requests on Azure Repos for an answer yet.",
        ));
    }
    let slug = &repository.repo().slug;
    let Ok(pull) = repository
        .github_read(&format!("repos/{slug}/pulls/{number}"))
        .await?
    else {
        return Ok(Told::unknown("GitHub didn't show it to Proofkin."));
    };
    let merged = pull["merged"].as_bool() == Some(true) || pull["merged_at"].is_string();
    let mut told = if merged {
        Told::known(format!("It was merged{}.", on(&pull["merged_at"])))
    } else if pull["state"].as_str() == Some("closed") {
        return Ok(Told::known("It was closed without being merged."));
    } else if pull["draft"].as_bool() == Some(true) {
        Told::known("It is open, as a draft.")
    } else {
        Told::known("It is open.")
    };
    let checks = match pull["head"]["sha"].as_str() {
        Some(head) => repository.required_checks(number, head).await,
        None => Err("GitHub didn't say its head".to_owned()),
    };
    told = told.and(match checks {
        Ok(Checks::Passed(said)) => Told::known(sentence(&said)),
        Ok(Checks::Pending(said)) => Told::known(format!("Its checks aren't done: {said}.")),
        Ok(Checks::Failed(said)) => Told::known(format!("Its checks failed: {said}.")),
        Err(_) => Told::unknown("Proofkin couldn't read its checks."),
    });
    if merged {
        let sha = pull["merge_commit_sha"].as_str().unwrap_or_default();
        let at = pull["merged_at"].as_str().unwrap_or_default();
        told = told.and(shipped(repository, sha, at).await?);
    }
    Ok(told)
}

/// The release of `repository` on GitHub its commit `sha`, merged at `merged_at`, shipped in:
/// of its newest [`MAX_RELEASES_LISTED`] published releases, the oldest published since then
/// that has the commit, as GitHub compares them, asking of at most [`MAX_COMPARES`]; or that it
/// isn't in one yet, once every release that could have it doesn't. A release since then whose
/// tag can't be compared (see [`name_ok`]) leaves it unsure.
async fn shipped(repository: &Repository, sha: &str, merged_at: &str) -> Result<Told, String> {
    let unsure = || Told::unknown("Proofkin can't tell which release it shipped in.");
    if !commit_ok(sha) || merged_at.is_empty() {
        return Ok(unsure());
    }
    let slug = &repository.repo().slug;
    let endpoint = format!("repos/{slug}/releases?per_page={MAX_RELEASES_LISTED}");
    let Ok(listed) = repository.github_read(&endpoint).await? else {
        return Ok(unsure());
    };
    let listed: Vec<&Value> = listed.as_array().into_iter().flatten().collect();
    fn published<'a>(release: &&'a Value) -> Option<&'a str> {
        let at = release["published_at"].as_str()?;
        (release["draft"].as_bool() != Some(true)).then_some(at)
    }
    // When it listed a full page of releases all published since the merge, an older one it
    // didn't list may have the commit first.
    let all_listed = listed.len() < MAX_RELEASES_LISTED
        || listed.iter().filter_map(published).any(|at| at < merged_at);
    // A release whose tag can't go in a compare's path is kept, unread: it may have the commit.
    let mut since: Vec<(Option<&str>, &str, bool)> = listed
        .iter()
        .filter_map(|release| {
            let at = published(release).filter(|at| *at >= merged_at)?;
            let tag = release["tag_name"].as_str().filter(|tag| name_ok(tag));
            Some((tag, at, release["prerelease"].as_bool() == Some(true)))
        })
        .collect();
    since.sort_by(|a, b| a.1.cmp(b.1));
    let mut missed = false;
    for (tag, at, prerelease) in since.iter().take(MAX_COMPARES) {
        let Some(tag) = tag else {
            missed = true;
            continue;
        };
        let endpoint = format!("repos/{slug}/compare/{sha}...{tag}");
        let Ok(compared) = repository.github_read(&endpoint).await? else {
            missed = true;
            continue;
        };
        if !matches!(compared["status"].as_str(), Some("ahead" | "identical")) {
            continue;
        }
        let kind = if *prerelease {
            "pre-release"
        } else {
            "release"
        };
        let day = on(&Value::from(*at));
        if all_listed && !missed {
            return Ok(Told::known(format!(
                "It shipped in {kind} `{tag}`, published{day}."
            )));
        }
        return Ok(
            Told::known(format!("It is in {kind} `{tag}`, published{day}.")).and(Told::unknown(
                "Proofkin can't tell whether an earlier release has it.",
            )),
        );
    }
    if missed || !all_listed || since.len() > MAX_COMPARES {
        return Ok(unsure());
    }
    Ok(Told::known("It isn't in a published release yet."))
}

/// What GitHub says of the release `version` of `repo` (`host/slug`), by its tag as written,
/// then with or without its leading `v`: published and when, as a pre-release or not, or a
/// draft; or that there is no such release.
pub(super) async fn release(about: &About<'_>, repo: &str, version: &str) -> Result<Told, String> {
    let repository = match reach(about, repo).await {
        Ok(repository) => repository,
        Err(told) => return Ok(told),
    };
    if !repository.on_github() {
        return Ok(Told::unknown(
            "Proofkin reads releases only on GitHub, for now.",
        ));
    }
    let other = match version.strip_prefix(['v', 'V']) {
        Some(bare) => bare.to_owned(),
        None => format!("v{version}"),
    };
    let slug = &repository.repo().slug;
    for tag in [version, other.as_str()] {
        if !name_ok(tag) {
            continue;
        }
        let found = repository
            .github_read(&format!("repos/{slug}/releases/tags/{tag}"))
            .await?;
        let release = match found {
            Ok(release) => release,
            Err(why) if not_found(&why) => continue,
            Err(_) => return Ok(Told::unknown("GitHub didn't show it to Proofkin.")),
        };
        return Ok(if release["draft"].as_bool() == Some(true) {
            Told::known(format!(
                "Release `{tag}` is a draft: it isn't published yet."
            ))
        } else if release["prerelease"].as_bool() == Some(true) {
            let day = on(&release["published_at"]);
            Told::known(format!("`{tag}` was published as a pre-release{day}."))
        } else {
            let day = on(&release["published_at"]);
            Told::known(format!("Release `{tag}` was published{day}."))
        });
    }
    Ok(Told::known(format!(
        "Proofkin found no release `{version}` of {repo} on GitHub."
    )))
}

/// What Azure Boards says of work item `id` of the organization `organization` (any, when
/// none), read with the account of `repo` (`host/slug`), which must be on Azure Repos with the
/// work item in the project where it keeps its work items (its own, unless its Inbox settings
/// name another of its organization): its state.
pub(super) async fn work_item(
    about: &About<'_>,
    repo: &str,
    organization: Option<&str>,
    id: u64,
) -> Result<Told, String> {
    let repository = match reach(about, repo).await {
        Ok(repository) => repository,
        Err(told) => return Ok(told),
    };
    let unread = || Told::unknown("Proofkin couldn't read it in Azure Boards.");
    if repository.on_github() {
        return Ok(Told::unknown(
            "Proofkin reads Azure Boards work items only for a repository on Azure Repos, for \
             now.",
        ));
    }
    let Ok(azure) = repository.azure() else {
        return Ok(unread());
    };
    let kept_in = match super::work_items_of(about.profile, repo) {
        Some(WorkItems::AzureBoards {
            organization,
            project,
            ..
        }) => {
            if !organization.eq_ignore_ascii_case(&azure.organization) {
                return Ok(Told::unknown(format!(
                    "{repo} keeps its work items in another organization, where Proofkin \
                     doesn't read them yet."
                )));
            }
            project
        }
        _ => azure.project.clone(),
    };
    if organization.is_some_and(|org| !org.eq_ignore_ascii_case(&azure.organization)) {
        return Ok(Told::unknown(format!(
            "It isn't in the organization of {repo}, where Proofkin reads work items."
        )));
    }
    let (named, org) = (
        format!("--id={id}"),
        format!("--organization={}", azure.organization_url()),
    );
    let args = [
        "boards",
        "work-item",
        "show",
        &named,
        &org,
        "--output",
        "json",
    ];
    let Ok(item) = repository.az(&args).await else {
        return Ok(unread());
    };
    let fields = &item["fields"];
    let project = fields["System.TeamProject"].as_str().unwrap_or_default();
    if !project.eq_ignore_ascii_case(&kept_in) {
        return Ok(Told::unknown(format!(
            "It isn't in the project where {repo} keeps its work items, where Proofkin reads \
             them."
        )));
    }
    let state = fields["System.State"].as_str().unwrap_or_default();
    let shown = state.replace(' ', "-");
    if !name_ok(&shown) {
        return Ok(unread());
    }
    Ok(Told::known(format!(
        "Its state in Azure Boards is `{state}`."
    )))
}
