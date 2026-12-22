//! The refs an Inbox item is about: the Azure Boards work items, GitHub issues, pull requests
//! (GitHub's or Azure Repos') and repositories it links to or names. Items with the same ref
//! join one request (see [`super::requests`]).
//!
//! [`find`] reads them from a text:
//!
//! - links on github.com and GitHub Enterprise Cloud (`*.ghe.com`), and their REST API's
//!   (`api.github.com/repos/...`): `/<owner>/<repo>/pull/<n>`, `/<owner>/<repo>/issues/<n>`,
//!   and any other page of a repository;
//! - links on Azure DevOps (dev.azure.com and an organization's visualstudio.com): a work
//!   item's (`/_workitems/edit/<id>`, or the REST API's `/_apis/wit/workitems/<id>`), a pull
//!   request's (`/_git/<repo>/pullrequest/<id>`), and any other page of a repository;
//! - a work item's ID as Azure Boards names it in GitHub (`AB#<id>`), which leaves out its
//!   organization.
//!
//! A GitHub Enterprise Server's links, on a host of its own, aren't recognized in a text: its
//! source gives the refs it knows (see [`super::Arrived::refs`]).

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::repo_account::{AzureRepo, RepoHost};

/// A work item, issue, pull request or repository an item is about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Ref {
    /// An Azure Boards work item: its organization, in lower case, unless the item named it
    /// by ID only (`AB#123`), and its ID.
    WorkItem {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        organization: Option<String>,
        id: u64,
    },
    /// A GitHub issue: its repository (`host/owner/repo`) and number.
    Issue { repo: String, number: u64 },
    /// A pull request: its repository as a connected repository names it (`host/owner/repo`
    /// on GitHub, `dev.azure.com/<org>/<project>/<repo>` on Azure Repos) and its number.
    PullRequest { repo: String, number: u64 },
    /// A repository, named as for [`Ref::PullRequest`]. It doesn't join requests: many
    /// different requests are about one repository.
    Repository { repo: String },
}

impl Ref {
    /// Whether items with this ref join one request: all but a repository.
    pub fn joins(&self) -> bool {
        !matches!(self, Self::Repository { .. })
    }

    /// The repository it is in or is, as [`Ref::PullRequest`] names it; none for a work item.
    pub fn repo(&self) -> Option<&str> {
        match self {
            Self::WorkItem { .. } => None,
            Self::Issue { repo, .. }
            | Self::PullRequest { repo, .. }
            | Self::Repository { repo } => Some(repo),
        }
    }

    /// Whether it names the same thing as `other`. Names compare in any case. A work item
    /// named by ID only is the same as one with that ID in any organization. On GitHub,
    /// whose issues and pull requests share their numbers, an issue is the same as a pull
    /// request with its number in its repository: a notification's link to a pull request
    /// may take the form of an issue's.
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::WorkItem {
                    organization: a,
                    id: i,
                },
                Self::WorkItem {
                    organization: b,
                    id: j,
                },
            ) => {
                i == j
                    && match (a, b) {
                        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                        _ => true,
                    }
            }
            (
                Self::Issue { repo: a, number: i } | Self::PullRequest { repo: a, number: i },
                Self::Issue { repo: b, number: j } | Self::PullRequest { repo: b, number: j },
            ) => {
                let kinds_match =
                    std::mem::discriminant(self) == std::mem::discriminant(other) || on_github(a);
                kinds_match && i == j && a.eq_ignore_ascii_case(b)
            }
            (Self::Repository { repo: a }, Self::Repository { repo: b }) => {
                a.eq_ignore_ascii_case(b)
            }
            _ => false,
        }
    }

    /// The names a deleted request keeps it under, hashed (see [`super::requests::Gone`]): a ref
    /// [`Ref::same`] as it is looked up by one of them (see [`Ref::looked_up_as`]). None for a
    /// repository, which doesn't join requests.
    pub(super) fn kept_as(&self) -> Vec<String> {
        match self {
            Self::WorkItem { organization, id } => {
                let org = organization
                    .as_deref()
                    .map_or("*".to_owned(), str::to_ascii_lowercase);
                vec![format!("work-item:{id}"), format!("work-item:{org}:{id}")]
            }
            _ => self.looked_up_as(),
        }
    }

    /// The names a later item's ref is looked up by among those a deleted request keeps (see
    /// [`Ref::kept_as`]): a work item named by ID only matches one with that ID in any
    /// organization, and one with an organization matches one with that organization or none.
    /// On GitHub an issue and a pull request share their numbers, as [`Ref::same`] says.
    pub(super) fn looked_up_as(&self) -> Vec<String> {
        match self {
            Self::WorkItem {
                organization: None,
                id,
            } => vec![format!("work-item:{id}")],
            Self::WorkItem {
                organization: Some(org),
                id,
            } => vec![
                format!("work-item:{}:{id}", org.to_ascii_lowercase()),
                format!("work-item:*:{id}"),
            ],
            Self::Issue { repo, number } | Self::PullRequest { repo, number } => {
                let kind = match self {
                    _ if on_github(repo) => "github",
                    Self::Issue { .. } => "issue",
                    _ => "pull-request",
                };
                vec![format!("{kind}:{}#{number}", repo.to_ascii_lowercase())]
            }
            Self::Repository { .. } => Vec::new(),
        }
    }
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkItem {
                organization: Some(org),
                id,
            } => write!(f, "work item {id} in {org}"),
            Self::WorkItem {
                organization: None,
                id,
            } => write!(f, "work item {id}"),
            Self::Issue { repo, number } => write!(f, "issue {repo}#{number}"),
            Self::PullRequest { repo, number } => write!(f, "pull request {repo}#{number}"),
            Self::Repository { repo } => write!(f, "repository {repo}"),
        }
    }
}

/// Whether the repository `repo` (`host/...`) is on GitHub.
fn on_github(repo: &str) -> bool {
    let host = repo.split('/').next().unwrap_or_default();
    RepoHost::of_host(host) == RepoHost::Github
}

/// A link in a text: up to a space, a quote, or a bracket around it.
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\bhttps?://[a-z0-9.-]+(?::\d+)?(?:/[^\s<>"'`()\[\]{}|\\^]*)?"#)
        .expect("valid regex")
});

/// A work item's ID as Azure Boards names it in GitHub.
static BOARDS_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bAB#(\d{1,10})\b").expect("valid regex"));

/// The refs in `text`, in the order they come, each once, at most [`super::MAX_REFS`].
pub fn find(text: &str) -> Vec<Ref> {
    let mut found: Vec<(usize, Ref)> = LINK
        .find_iter(text)
        .filter_map(|link| {
            let url = link
                .as_str()
                .trim_end_matches(['.', ',', ';', ':', '!', '?']);
            of_url(url).map(|r| (link.start(), r))
        })
        .collect();
    found.extend(BOARDS_ID.captures_iter(text).filter_map(|caps| {
        let id = caps.get(1)?.as_str().parse().ok()?;
        let at = caps.get(0)?.start();
        Some((
            at,
            Ref::WorkItem {
                organization: None,
                id,
            },
        ))
    }));
    found.sort_by_key(|(at, _)| *at);
    let mut refs: Vec<Ref> = Vec::new();
    for (_, r) in found {
        if !refs.contains(&r) && refs.len() < super::MAX_REFS {
            refs.push(r);
        }
    }
    refs
}

/// The first parts of a github.com path that aren't an owner.
const GITHUB_PAGES: &[&str] = &[
    "about",
    "account",
    "apps",
    "codespaces",
    "collections",
    "dashboard",
    "enterprises",
    "events",
    "explore",
    "features",
    "issues",
    "login",
    "marketplace",
    "new",
    "notifications",
    "organizations",
    "orgs",
    "pricing",
    "pulls",
    "search",
    "settings",
    "site",
    "sponsors",
    "topics",
    "trending",
    "users",
];

/// A number in a link that can be an issue's, a pull request's or a work item's.
fn number(text: &str) -> Option<u64> {
    text.parse::<u64>().ok().filter(|n| *n > 0)
}

/// The ref the link `url` is to, if it is to a work item, an issue, a pull request or a
/// repository on GitHub or Azure DevOps.
pub fn of_url(url: &str) -> Option<Ref> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = authority.split(':').next()?.to_ascii_lowercase();
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    if RepoHost::of_host(&host) == RepoHost::AzureRepos {
        return of_azure_url(url, &host, &parts);
    }
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let web_host = host.strip_prefix("api.").unwrap_or(host);
    if web_host != "github.com" && !web_host.ends_with(".ghe.com") {
        return None;
    }
    let (owner, name, rest) = match (host.starts_with("api."), parts.as_slice()) {
        (true, ["repos", owner, name, rest @ ..]) | (false, [owner, name, rest @ ..]) => {
            (*owner, *name, rest)
        }
        _ => return None,
    };
    let name = name.strip_suffix(".git").unwrap_or(name);
    let slug = format!("{owner}/{name}");
    if GITHUB_PAGES.contains(&owner.to_ascii_lowercase().as_str())
        || !crate::github::valid_repo_slug(&slug)
    {
        return None;
    }
    let repo = format!("{web_host}/{slug}");
    Some(match rest {
        ["pull" | "pulls", n, ..] if number(n).is_some() => Ref::PullRequest {
            repo,
            number: number(n)?,
        },
        ["issues", n, ..] if number(n).is_some() => Ref::Issue {
            repo,
            number: number(n)?,
        },
        _ => Ref::Repository { repo },
    })
}

/// The ref the Azure DevOps link `url`, on `host` with the path `parts`, is to.
fn of_azure_url(url: &str, host: &str, parts: &[&str]) -> Option<Ref> {
    let lower: Vec<String> = parts.iter().map(|part| part.to_ascii_lowercase()).collect();
    let work_item = lower.windows(3).find_map(|w| match w {
        [a, b, id] if (a == "_workitems" && b == "edit") || (a == "wit" && b == "workitems") => {
            number(id)
        }
        _ => None,
    });
    if let Some(id) = work_item {
        let organization = match host.strip_suffix(".visualstudio.com") {
            Some(org) => org.to_owned(),
            None => lower.first()?.clone(),
        };
        let org_ok = !organization.is_empty()
            && organization.len() <= 50
            && !organization.starts_with('-')
            && organization
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-');
        return org_ok.then_some(Ref::WorkItem {
            organization: Some(organization),
            id,
        });
    }
    let repo = AzureRepo::parse_remote(url).ok()?.repo_ref().to_string();
    let git = lower.iter().position(|part| part == "_git")?;
    match lower.get(git + 2..git + 4) {
        Some([page, id]) if page == "pullrequest" => Some(Ref::PullRequest {
            repo,
            number: number(id)?,
        }),
        _ => Some(Ref::Repository { repo }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(repo: &str, number: u64) -> Ref {
        Ref::PullRequest {
            repo: repo.into(),
            number,
        }
    }

    fn work_item(organization: Option<&str>, id: u64) -> Ref {
        Ref::WorkItem {
            organization: organization.map(str::to_owned),
            id,
        }
    }

    /// GitHub's links to pull requests, issues and repositories, on github.com, a GHE.com
    /// host and their REST APIs, are refs; a page of github.com that isn't a repository's,
    /// and another host's link, aren't.
    #[test]
    fn github_links_are_pull_requests_issues_and_repositories() {
        let widgets = "github.com/contoso-labs/widgets";
        for (url, expected) in [
            (
                "https://github.com/contoso-labs/widgets/pull/12/files#diff-1",
                Some(pull(widgets, 12)),
            ),
            (
                "https://api.github.com/repos/contoso-labs/widgets/pulls/12",
                Some(pull(widgets, 12)),
            ),
            (
                "https://github.com/contoso-labs/widgets/issues/7#issuecomment-1",
                Some(Ref::Issue {
                    repo: widgets.into(),
                    number: 7,
                }),
            ),
            (
                "https://fabrikam.ghe.com/team/gadgets/pull/3",
                Some(pull("fabrikam.ghe.com/team/gadgets", 3)),
            ),
            (
                "https://api.fabrikam.ghe.com/repos/team/gadgets/issues/4",
                Some(Ref::Issue {
                    repo: "fabrikam.ghe.com/team/gadgets".into(),
                    number: 4,
                }),
            ),
            (
                "https://www.github.com/contoso-labs/widgets.git",
                Some(Ref::Repository {
                    repo: widgets.into(),
                }),
            ),
            (
                "https://github.com/contoso-labs/widgets/blob/main/README.md",
                Some(Ref::Repository {
                    repo: widgets.into(),
                }),
            ),
            ("https://github.com/notifications/beta", None),
            ("https://github.com/contoso-labs", None),
            ("https://example.com/contoso-labs/widgets/pull/12", None),
            ("ftp://github.com/contoso-labs/widgets", None),
        ] {
            assert_eq!(of_url(url), expected, "{url}");
        }
    }

    /// Azure DevOps' links to work items, pull requests and repositories, on dev.azure.com and
    /// an organization's visualstudio.com, are refs, a work item's with its organization in
    /// lower case.
    #[test]
    fn azure_devops_links_are_work_items_pull_requests_and_repositories() {
        let app = "dev.azure.com/fabrikam-dev/Gadgets/app";
        for (url, expected) in [
            (
                "https://dev.azure.com/Fabrikam-Dev/Gadgets/_workitems/edit/4521",
                Some(work_item(Some("fabrikam-dev"), 4521)),
            ),
            (
                "https://fabrikam-dev.visualstudio.com/Gadgets/_workitems/edit/4521/",
                Some(work_item(Some("fabrikam-dev"), 4521)),
            ),
            (
                "https://dev.azure.com/fabrikam-dev/_apis/wit/workItems/88",
                Some(work_item(Some("fabrikam-dev"), 88)),
            ),
            (
                "https://dev.azure.com/fabrikam-dev/Gadgets/_git/app/pullrequest/31?_a=files",
                Some(pull(app, 31)),
            ),
            (
                "https://fabrikam-dev.visualstudio.com/DefaultCollection/Gadgets/_git/app",
                Some(Ref::Repository { repo: app.into() }),
            ),
            ("https://dev.azure.com/fabrikam-dev/Gadgets/_boards", None),
        ] {
            assert_eq!(of_url(url), expected, "{url}");
        }
    }

    /// A text's refs are its links' and its `AB#` IDs, in order and each once; punctuation
    /// after a link isn't part of it, and an ID in a word isn't one.
    #[test]
    fn a_text_s_refs_are_its_links_and_boards_ids_in_order_once_each() {
        let text = "Could you review https://github.com/contoso-labs/widgets/pull/12? It fixes \
                    AB#4521 (see https://dev.azure.com/fabrikam-dev/Gadgets/_workitems/edit/9).\n\
                    Again: <https://github.com/contoso-labs/widgets/pull/12>, and xAB#5 is no ID.";
        assert_eq!(
            find(text),
            [
                pull("github.com/contoso-labs/widgets", 12),
                work_item(None, 4521),
                work_item(Some("fabrikam-dev"), 9),
            ]
        );
        assert!(find("nothing here, not even #12 or owner/repo#3").is_empty());
    }

    /// Refs name the same thing in any case. A work item named by ID only is the same as one
    /// with its ID in any organization; on GitHub an issue and a pull request with one number
    /// are the same, but not on Azure Repos, nor in another repository. A repository doesn't
    /// join requests.
    #[test]
    fn refs_are_the_same_across_case_organizations_and_github_s_shared_numbers() {
        let widgets = "github.com/contoso-labs/widgets";
        let issue = Ref::Issue {
            repo: widgets.into(),
            number: 12,
        };
        assert!(pull(widgets, 12).same(&pull("github.com/Contoso-Labs/Widgets", 12)));
        assert!(pull(widgets, 12).same(&issue));
        assert!(issue.same(&pull(widgets, 12)));
        assert!(!pull(widgets, 12).same(&pull(widgets, 13)));
        assert!(!pull(widgets, 12).same(&pull("github.com/contoso-labs/gizmos", 12)));
        let azure = Ref::Issue {
            repo: "dev.azure.com/fabrikam-dev/Gadgets/app".into(),
            number: 31,
        };
        assert!(!azure.same(&pull("dev.azure.com/fabrikam-dev/Gadgets/app", 31)));

        assert!(work_item(None, 9).same(&work_item(Some("fabrikam-dev"), 9)));
        assert!(work_item(Some("fabrikam-dev"), 9).same(&work_item(Some("Fabrikam-Dev"), 9)));
        assert!(!work_item(Some("fabrikam-dev"), 9).same(&work_item(Some("tailspin"), 9)));
        assert!(!work_item(None, 9).same(&work_item(None, 10)));
        assert!(!work_item(None, 12).same(&issue));

        let repo = Ref::Repository {
            repo: widgets.into(),
        };
        assert!(!repo.joins());
        assert!(issue.joins() && work_item(None, 9).joins());
    }
}
