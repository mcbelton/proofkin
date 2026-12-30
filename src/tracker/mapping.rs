//! Trackers mapped to repositories (#2197). A tracker is defined once: a GitHub repository's
//! issues on any host the owner has an account on (optionally with a GitHub Project's board
//! there), or an Azure DevOps project's Azure Boards. Each linked or connected repository maps
//! to exactly one tracker (`proofkin tracker link <tracker> --repo <repository>`):
//!
//! - `own`: its own issues, on its host, with its account (a repository on Azure Repos: its
//!   project's Azure Boards);
//! - a shared tracker, such as one repository and board on a GHE.com host for all the owner's
//!   work repositories there;
//! - Azure Boards (`ado:<organization>/<project>`);
//! - `off`: its runs aren't tracked.
//!
//! A run whose plan names no tracker (`tracker:`, `track:`, `project:`) is tracked as the
//! repository it works in is mapped (see [`Slot::for_run`]), and one in a project that names no
//! tracker as the project's first repository is ([`of_project`]). A repository with no mapping of
//! its own is tracked by the profile's tracker link only when it is on that link's host: one
//! on another host isn't tracked. Each tracker acts with the account mapped to its repository
//! on its host (see [`TrackerConfig::credentials`]). They are kept in the profile's
//! `trackers.json`, which holds no secrets.

use super::*;
use crate::repo_account::{Cli, RepoAccounts, RepoHost, RepoRef};

/// Where a profile keeps its trackers and the repositories mapped to them.
pub const TRACKERS_FILE: &str = "trackers.json";

/// A tracker as a mapping names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TrackerRef {
    /// The repository's own issues, on its host, with its account; for a repository on Azure
    /// Repos, its project's Azure Boards.
    Own,
    /// Its runs aren't tracked.
    Off,
    /// A GitHub repository's issues (`owner/repo`) on `host`.
    Github { host: String, repo: String },
    /// An Azure DevOps project's Azure Boards (`ado:<organization>/<project>`).
    Boards { project: String },
}

impl TrackerRef {
    /// `own`, `off`, `ado:<organization>/<project>`, or a GitHub repository: `owner/repo` (on
    /// `default_host`), `host/owner/repo` or its URL.
    pub fn parse(input: &str, default_host: &str) -> Result<Self> {
        let text = input.trim();
        if text.eq_ignore_ascii_case("own") {
            return Ok(Self::Own);
        }
        if text.eq_ignore_ascii_case("off") {
            return Ok(Self::Off);
        }
        if names_boards(text) {
            return Ok(Self::Boards {
                project: BoardsProject::parse(text)?.to_string(),
            });
        }
        let (host, repo) = crate::github::parse_repo(text, default_host).with_context(|| {
            format!(
                "a tracker is own, off, owner/repo, host/owner/repo or \
                 ado:<organization>/<project>; got {text:?}"
            )
        })?;
        if !crate::github::valid_repo_slug(&repo) {
            bail!("{text:?} isn't a GitHub repository (owner/repo)");
        }
        Ok(Self::Github {
            host: host.to_ascii_lowercase(),
            repo,
        })
    }

    /// Whether it is `other`, whatever their case.
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Own, Self::Own) | (Self::Off, Self::Off) => true,
            (Self::Github { host, repo }, Self::Github { host: h, repo: r }) => {
                host.eq_ignore_ascii_case(h) && repo.eq_ignore_ascii_case(r)
            }
            (Self::Boards { project }, Self::Boards { project: p }) => {
                project.eq_ignore_ascii_case(p)
            }
            _ => false,
        }
    }
}

impl std::fmt::Display for TrackerRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Own => f.write_str("own"),
            Self::Off => f.write_str("off"),
            Self::Github { host, repo } => write!(f, "{host}/{repo}"),
            Self::Boards { project } => f.write_str(project),
        }
    }
}

/// A tracker defined once, which repositories map to: a GitHub repository's issues with its
/// board, if it has one, or an Azure DevOps project's Azure Boards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinedTracker {
    pub tracker: TrackerRef,
    /// The GitHub Project whose board its issues go on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
}

/// A repository and the tracker it maps to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappedRepo {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub tracker: TrackerRef,
}

/// The profile's `trackers.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoTrackers {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trackers: Vec<DefinedTracker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<MappedRepo>,
}

impl RepoTrackers {
    pub fn path(profile: &Profile) -> PathBuf {
        profile.dir.join(TRACKERS_FILE)
    }

    pub fn load(profile: &Profile) -> Result<Self> {
        let path = Self::path(profile);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Changes the file under its lock.
    pub fn update<T>(profile: &Profile, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let path = Self::path(profile);
        let _lock = FileLock::acquire(&path)?;
        let mut trackers = Self::load(profile)?;
        let out = change(&mut trackers)?;
        write_atomic(&path, &serde_json::to_vec_pretty(&trackers)?)?;
        Ok(out)
    }

    /// The tracker `repo` maps to, if it has a mapping of its own.
    pub fn of_repo(&self, repo: &RepoRef) -> Option<&TrackerRef> {
        self.repos
            .iter()
            .find(|mapped| same_repo(&mapped.repo, repo))
            .map(|mapped| &mapped.tracker)
    }

    /// The definition of `tracker`, a GitHub repository's issues or Azure Boards.
    pub fn defined(&self, tracker: &TrackerRef) -> Option<&DefinedTracker> {
        self.trackers.iter().find(|d| d.tracker.same(tracker))
    }

    /// Maps `repo` to `tracker`, defining it if it isn't yet; `project`, if given, becomes the
    /// board of that tracker, for every repository mapped to it. A tracker no repository maps to
    /// any more is forgotten.
    pub fn map(&mut self, repo: RepoRef, tracker: TrackerRef, project: Option<ProjectRef>) {
        if matches!(
            tracker,
            TrackerRef::Github { .. } | TrackerRef::Boards { .. }
        ) {
            match self.trackers.iter_mut().find(|d| d.tracker.same(&tracker)) {
                Some(defined) => {
                    if project.is_some() {
                        defined.project = project;
                    }
                }
                None => self.trackers.push(DefinedTracker {
                    tracker: tracker.clone(),
                    project,
                }),
            }
        }
        match self.repos.iter_mut().find(|m| same_repo(&m.repo, &repo)) {
            Some(mapped) => mapped.tracker = tracker,
            None => self.repos.push(MappedRepo { repo, tracker }),
        }
        let repos = &self.repos;
        self.trackers
            .retain(|d| repos.iter().any(|m| m.tracker.same(&d.tracker)));
    }
}

pub(super) fn same_repo(a: &RepoRef, b: &RepoRef) -> bool {
    a.host.eq_ignore_ascii_case(&b.host) && a.slug.eq_ignore_ascii_case(&b.slug)
}

/// How a repository's runs are tracked, from its mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Mapped {
    /// Not tracked.
    Off,
    /// In a GitHub repository's issues.
    Github {
        host: String,
        repo: String,
        project: Option<ProjectRef>,
    },
    /// In an Azure DevOps project's Azure Boards: as `repo`'s own tracker, reached with its
    /// account, or (none) as a tracker named by itself.
    Boards {
        project: BoardsProject,
        repo: Option<RepoRef>,
    },
}

/// How `profile` maps `work`, the repository a run works in: none when it has no mapping of its
/// own.
pub(super) fn of_repo(profile: &Profile, work: &RepoRef) -> Result<Option<Mapped>> {
    let trackers = RepoTrackers::load(profile)?;
    let Some(tracker) = trackers.of_repo(work) else {
        return Ok(None);
    };
    Ok(Some(match tracker {
        TrackerRef::Off => Mapped::Off,
        TrackerRef::Own => own(work)?,
        TrackerRef::Github { host, repo } => Mapped::Github {
            host: host.clone(),
            repo: repo.clone(),
            project: trackers
                .defined(tracker)
                .and_then(|defined| defined.project.clone()),
        },
        TrackerRef::Boards { project } => Mapped::Boards {
            project: BoardsProject::parse(project)?,
            repo: None,
        },
    }))
}

/// The host of a tracker named without one: the profile's GitHub host, else github.com. Without
/// a sign-in, a tracker there has no account to act with: its credentials say so.
pub(crate) fn own_host(profile: &Profile) -> String {
    github_host(profile).unwrap_or_else(|_| DEFAULT_HOST.to_owned())
}

/// The tracker of `repo` itself (see [`TrackerRef::Own`]).
fn own(repo: &RepoRef) -> Result<Mapped> {
    Ok(match repo.host_kind() {
        RepoHost::Github => Mapped::Github {
            host: repo.host.clone(),
            repo: repo.slug.clone(),
            project: None,
        },
        RepoHost::AzureRepos => {
            let azure = crate::repo_account::AzureRepo::of_linked(&repo.host, &repo.slug)?;
            Mapped::Boards {
                project: BoardsProject {
                    organization: azure.organization,
                    project: azure.project,
                },
                repo: Some(repo.clone()),
            }
        }
    })
}

/// How the project `plan` is in tracks its run, which works in `repos`: in the tracker the
/// project names (on the host it names, else the profile's), else as its first repository is
/// mapped, else in that repository's own tracker. A first repository named without a host is on
/// the one known for it ([`WorkRepos::project_hosts`]), else on the profile's; on several, the
/// project must name it. None when the plan names a tracker of its own, or is in no project.
/// `track: off` is the caller's to check.
pub(super) fn of_project(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<Mapped>> {
    if names_tracker(plan) {
        return Ok(None);
    }
    let Some(project) = crate::project::of_plan(profile, plan)? else {
        return Ok(None);
    };
    let own_host = || own_host(profile);
    let Some(first) = project.tracked_as() else {
        let named = project.tracker_or_first();
        if names_boards(named) {
            return Ok(Some(Mapped::Boards {
                project: BoardsProject::parse(named)?,
                repo: None,
            }));
        }
        let (host, repo) = crate::plan::split_tracker_host(named);
        return Ok(Some(Mapped::Github {
            host: host.map_or_else(own_host, str::to_ascii_lowercase),
            repo: repo.to_owned(),
            project: None,
        }));
    };
    let host = match (first.host, repos.project_hosts.as_slice()) {
        (Some(host), _) => host.to_ascii_lowercase(),
        (None, []) => own_host(),
        (None, [host]) => host.clone(),
        (None, hosts) => bail!("{}", project.asks_host(&first.slug, hosts)),
    };
    let first = RepoRef {
        host,
        slug: first.slug,
    };
    match of_repo(profile, &first)? {
        Some(mapped) => Ok(Some(mapped)),
        None => own(&first).map(Some),
    }
}

/// Where the runs of `project`'s plans are tracked, as people and models are told: as
/// [`crate::project::Project::tracked_in`] says, but for a project with no tracker whose first
/// repository `profile` maps to another tracker, or to off, that one. A first repository named
/// without a host is on the one known for it, with `peers` connected; its mapping is left out
/// while that is several.
pub fn project_tracked_in(
    profile: &Profile,
    project: &crate::project::Project,
    peers: &[PeerInfo],
) -> String {
    let named = project.tracked_in();
    let Some(first) = project.tracked_as() else {
        return named;
    };
    let trackers = RepoTrackers::load(profile).unwrap_or_default();
    let mut mapped = trackers.repos.iter();
    if !mapped.any(|m| m.repo.slug.eq_ignore_ascii_case(&first.slug)) {
        return named;
    }
    let hosts = match first.host {
        Some(host) => vec![host],
        None => first_hosts(profile, &first.slug, peers, &[]),
    };
    let [host] = hosts.as_slice() else {
        return named;
    };
    let first = RepoRef {
        host: host.to_ascii_lowercase(),
        slug: first.slug,
    };
    match trackers.of_repo(&first) {
        Some(tracker @ (TrackerRef::Github { .. } | TrackerRef::Boards { .. })) => {
            tracker.to_string()
        }
        Some(TrackerRef::Off) => {
            format!(
                "no tracker ({} is mapped to off)",
                project.tracker_or_first()
            )
        }
        Some(TrackerRef::Own) | None => named,
    }
}

/// How `plan`'s run, which works in `repos` and whose plan names no tracker, is tracked: as its
/// project says ([`of_project`]), else as the one repository it works in is mapped. None leaves
/// it to the linked tracker.
pub(super) fn of_run(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Result<Option<Mapped>> {
    if let Some(mapped) = of_project(profile, plan, repos)? {
        return Ok(Some(mapped));
    }
    match repos.one() {
        Some(work) => of_repo(profile, &work),
        None => Ok(None),
    }
}

/// The repository whose own tracker `boards` is for `plan`'s run, which works in `repos`: the
/// run reaches it with that repository's account. None when the plan, its project or a mapping
/// names `boards` itself.
pub(super) fn boards_repo(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
    boards: &BoardsProject,
) -> Option<RepoRef> {
    if names_tracker(plan) {
        return None;
    }
    match of_run(profile, plan, repos) {
        Ok(Some(Mapped::Boards { project, repo })) if project.same(boards) => repo,
        _ => None,
    }
}

/// Whether `plan` names its run's tracker itself, in `tracker:` or `track:`.
fn names_tracker(plan: &Plan) -> bool {
    plan.tracking_repo().is_some() || plan.boards_tracker().is_some()
}

/// Who a GitHub tracker acts as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TrackerAccount {
    /// The account its repository was connected to on its host (`repo-accounts.json`).
    Kept(crate::repo_account::Connected),
    /// The profile's GitHub account, for a tracker on its host whose repository was connected
    /// to none.
    Profile,
}

/// The account a tracker in `repo` on `host` acts with: the one mapped to that repository on
/// that host, else the profile's GitHub account when it is on that host.
pub(super) fn tracker_account(profile: &Profile, host: &str, repo: &str) -> Result<TrackerAccount> {
    account_on(profile, host, repo)?.with_context(|| {
        format!(
            "{host}/{repo} has no account on {host}: connect it (proofkin repo connect), or map \
             it with an account: proofkin tracker link {host}/{repo} --repo <repository> \
             --account <login>"
        )
    })
}

/// [`tracker_account`], or none when `repo` has no account on `host`. Asks no host.
pub(crate) fn account_on(
    profile: &Profile,
    host: &str,
    repo: &str,
) -> Result<Option<TrackerAccount>> {
    if let Some(kept) = crate::repo_account::kept_github(profile, host, repo)? {
        return Ok(Some(TrackerAccount::Kept(kept)));
    }
    let own = github_host(profile).is_ok_and(|own| own.eq_ignore_ascii_case(host));
    Ok(own.then_some(TrackerAccount::Profile))
}

impl TrackerConfig {
    /// The credentials it acts with (see [`tracker_account`]), its token from gh (`cli`) or the
    /// OS credential store.
    pub(crate) async fn credentials(
        &self,
        profile: &Profile,
        cli: &Cli,
    ) -> Result<GithubCredentials> {
        issues_credentials(profile, &self.host, &self.repo, cli).await
    }
}

/// The credentials an issue in `repo` that a plan waits for is read with: on the host of the
/// plans' `tracker` (see [`super::plans_tracker`]), with the account its issues are reached with
/// there, else the profile's.
pub(crate) async fn wait_credentials(
    profile: &Profile,
    tracker: Option<&RepoRef>,
    repo: &str,
    cli: &Cli,
) -> Result<GithubCredentials> {
    match tracker {
        Some(tracker) => issues_credentials(profile, &tracker.host, repo, cli).await,
        None => profile.github(),
    }
}

/// The credentials the issues of `repo` on `host` are reached with (see [`tracker_account`]),
/// their token from gh (`cli`) or the OS credential store.
pub(super) async fn issues_credentials(
    profile: &Profile,
    host: &str,
    repo: &str,
    cli: &Cli,
) -> Result<GithubCredentials> {
    match tracker_account(profile, host, repo)? {
        TrackerAccount::Kept(kept) => {
            let owner = profile.account_profile()?;
            let store = crate::repo_account::OsCredentialStore::new(owner);
            let token = crate::repo_account::token(&kept.repo, &kept.account, &store, cli).await?;
            Ok(GithubCredentials {
                user: kept.account.login(),
                host: kept.repo.host,
                token,
            })
        }
        TrackerAccount::Profile => crate::repo_account::profile_github(profile, cli).await,
    }
}

/// The repositories a plan's run works in (see [`work_repositories`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkRepos {
    /// Each repository its folders are in, once.
    pub known: Vec<RepoRef>,
    /// Each folder whose repository is unknown: no member that holds it reports it now, and the
    /// profile has no record of it. The privacy guard tracks the run only in a private tracker
    /// then (see [`super::guard`]).
    pub unknown: Vec<String>,
    /// The hosts, in order, that the first repository of the plan's project is known to be on,
    /// when its tracker is the project's and the project names no host for it (see
    /// [`Slot::for_run`]): as linked folders report it, else as the profile's accounts and
    /// tracker mappings name it, else the one host of all the repositories the run works in.
    pub project_hosts: Vec<String>,
    /// For each repository of the plan's project that names no host, by its slug, the hosts it
    /// is known to be on, as [`Self::project_hosts`] says them of the first: what tells which
    /// repository an issue reference of the plan names (see [`super::IssueResolver`]).
    pub repo_hosts: Vec<(String, Vec<String>)>,
    /// Which repository the issue each step of the plan names is in (see [`IssuePlaces`]).
    pub issues: IssuePlaces,
}

impl WorkRepos {
    /// The repository the run works in, when all its folders that are in one are in the same:
    /// its tracker is the one that repository maps to (see [`Slot::for_run`]).
    pub fn one(&self) -> Option<RepoRef> {
        match self.known.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// Whether the run works in no repository: none of its folders is in one, nor in one unknown.
    pub fn none(&self) -> bool {
        self.known.is_empty() && self.unknown.is_empty()
    }
}

/// Each repository a plan's run works in, from the folders its steps work in: as the members on
/// `peers` that may run a step report its folder (the connected peer it is pinned to, or its
/// squad's members that are online and able to), else, when none of them does, as `profile`
/// recorded that folder by name: among its own linked repositories, its digital workers' (which
/// Connect a repository clones it on) and Connect's reading copies (for its own peers on other
/// machines). A folder neither gives is unknown; one a member reports with no repository is in
/// none. The privacy guard checks the run's tracker against each (see [`super::guard`]).
pub fn work_repositories(
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> WorkRepos {
    let mut repos = folder_repositories(profile, plan, peers, squads);
    repos.project_hosts = project_hosts(profile, plan, peers, &repos.known);
    if plan.names_issues() {
        if let Ok(Some(project)) = crate::project::of_plan(profile, plan) {
            repos.repo_hosts = repo_hosts(profile, &project, peers, &repos.known);
        }
        repos.issues = IssuePlaces::of(profile, plan, &repos);
    }
    repos
}

/// [`WorkRepos::repo_hosts`] of `project`, for a run that works in the repositories `known`.
pub(super) fn repo_hosts(
    profile: &Profile,
    project: &crate::project::Project,
    peers: &[PeerInfo],
    known: &[RepoRef],
) -> Vec<(String, Vec<String>)> {
    project
        .repos
        .iter()
        .filter(|repo| crate::github::valid_repo_slug(repo))
        .map(|slug| (slug.clone(), first_hosts(profile, slug, peers, known)))
        .collect()
}

/// [`work_repositories`] without the hosts of its project's first repository.
fn folder_repositories(
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> WorkRepos {
    let reported = crate::plan::work_folders(plan, peers, squads);
    let mut repos = WorkRepos {
        known: reported
            .repos
            .into_iter()
            .map(|(host, slug)| RepoRef {
                host: host.to_ascii_lowercase(),
                slug: slug.to_owned(),
            })
            .collect(),
        unknown: Vec::new(),
        project_hosts: Vec::new(),
        repo_hosts: Vec::new(),
        issues: IssuePlaces::default(),
    };
    if reported.unreported.is_empty() {
        return repos;
    }
    let recorded = recorded_folders(profile);
    for folder in reported.unreported {
        let mut named = recorded.iter().filter(|r| r.name == folder).peekable();
        if named.peek().is_none() {
            repos.unknown.push(folder);
            continue;
        }
        for linked in named {
            let repo = RepoRef {
                host: linked.host.to_ascii_lowercase(),
                slug: linked.slug.clone(),
            };
            if !repos.known.iter().any(|known| same_repo(known, &repo)) {
                repos.known.push(repo);
            }
        }
    }
    repos
}

/// [`WorkRepos::project_hosts`] of a run of `plan` that works in the repositories `known`. A
/// project it can't read gives none; [`of_project`] says why.
fn project_hosts(
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    known: &[RepoRef],
) -> Vec<String> {
    if names_tracker(plan) {
        return Vec::new();
    }
    let project = crate::project::of_plan(profile, plan).ok().flatten();
    let Some(first) = project
        .and_then(|project| project.tracked_as())
        .filter(|first| first.host.is_none())
    else {
        return Vec::new();
    };
    first_hosts(profile, &first.slug, peers, known)
}

/// The hosts, in order, that GitHub repository `slug`, a project's first and named without one,
/// is known to be on: those the folders of connected `peers` report, else those of the folders
/// `profile` recorded, else those its accounts and tracker mappings name it on, else the one
/// host of all the repositories `known` that the run works in, which also settles several
/// accounts and mappings.
pub(crate) fn first_hosts(
    profile: &Profile,
    slug: &str,
    peers: &[PeerInfo],
    known: &[RepoRef],
) -> Vec<String> {
    let reported = crate::project::hosts_of(slug, peers);
    if !reported.is_empty() {
        return reported;
    }
    let on_hosts = |repos: Vec<(String, String)>| -> Vec<String> {
        let hosts: std::collections::BTreeSet<String> = repos
            .into_iter()
            .filter(|(_, named)| named.eq_ignore_ascii_case(slug))
            .map(|(host, _)| host.to_ascii_lowercase())
            .collect();
        hosts.into_iter().collect()
    };
    let folders = recorded_folders(profile).into_iter();
    let recorded = on_hosts(folders.map(|linked| (linked.host, linked.slug)).collect());
    if !recorded.is_empty() {
        return recorded;
    }
    let named = on_hosts(named_repositories(profile));
    let shared = known
        .first()
        .filter(|one| one.host_kind() == RepoHost::Github)
        .map(|one| one.host.to_ascii_lowercase())
        .filter(|host| known.iter().all(|r| r.host.eq_ignore_ascii_case(host)));
    match shared {
        Some(host) if named.is_empty() || named.contains(&host) => vec![host],
        _ => named,
    }
}

/// The host and slug of each repository `profile` names with its host: those it was connected to
/// an account for, those mapped to a tracker, and the GitHub trackers they are mapped to. A
/// record it can't read gives none.
fn named_repositories(profile: &Profile) -> Vec<(String, String)> {
    let accounts = profile
        .account_profile()
        .and_then(|owner| RepoAccounts::load(&owner.dir))
        .unwrap_or_default();
    let trackers = RepoTrackers::load(profile).unwrap_or_default();
    let connected = accounts.accounts.into_iter().map(|c| c.repo);
    let mapped = trackers.repos.into_iter().map(|m| m.repo);
    let mut named: Vec<(String, String)> = connected
        .chain(mapped)
        .map(|repo| (repo.host, repo.slug))
        .collect();
    named.extend(
        trackers
            .trackers
            .into_iter()
            .filter_map(|d| match d.tracker {
                TrackerRef::Github { host, repo } => Some((host, repo)),
                _ => None,
            }),
    );
    named
}

/// The folders `profile` recorded the repositories of: its own linked repositories, its digital
/// workers' and Connect's reading copies. A record it can't read gives none.
fn recorded_folders(profile: &Profile) -> Vec<crate::github::Repo> {
    let workers = crate::workers::workers_of(profile).unwrap_or_default();
    std::iter::once(profile.repos_path())
        .chain(workers.iter().map(Profile::repos_path))
        .chain(crate::repo_connect::reading_copies(profile).ok())
        .filter_map(|path| crate::github::RepoStore::load(&path).ok())
        .flat_map(|store| store.repos)
        .collect()
}

/// A repository as `--repo` names it: a linked repository's folder, or `host/owner/repo`
/// (`owner/repo` on `default_host`), or an Azure Repos URL.
pub fn parse_repository(profile: &Profile, input: &str, default_host: &str) -> Result<RepoRef> {
    let text = input.trim();
    if !text.contains('/') {
        let repos = crate::github::RepoStore::load(&profile.repos_path())?;
        let linked = repos
            .repos
            .iter()
            .find(|r| r.name == text)
            .with_context(|| {
                format!(
                    "profile '{}' has no linked repository '{text}': give host/owner/repo",
                    profile.name
                )
            })?;
        return Ok(RepoRef {
            host: linked.host.to_ascii_lowercase(),
            slug: linked.slug.clone(),
        });
    }
    parse_named_repository(text, default_host)
}

/// A repository named without a profile's folders: `host/owner/repo` (`owner/repo` on
/// `default_host`), or an Azure Repos URL (see [`parse_repository`]).
pub(crate) fn parse_named_repository(text: &str, default_host: &str) -> Result<RepoRef> {
    if RepoHost::of_remote(text) == RepoHost::AzureRepos {
        return RepoRef::from_remote(text);
    }
    let (host, slug) = crate::github::parse_repo(text, default_host)?;
    if !crate::github::valid_repo_slug(&slug) {
        bail!("{text:?} isn't a GitHub repository (owner/repo)");
    }
    Ok(RepoRef {
        host: host.to_ascii_lowercase(),
        slug,
    })
}

/// What `proofkin tracker link <tracker> --repo <repository>` did.
#[derive(Clone)]
pub struct RepoLinked {
    pub repo: RepoRef,
    pub tracker: TrackerRef,
    /// The GitHub tracker it checked, if it is one.
    pub github: Option<Tracker>,
    /// The Azure Boards it checked, if it is one.
    pub boards: Option<LinkedBoards>,
}

/// Maps `repo` to `tracker` (see [`TrackerRef::parse`]), with `project`'s board for a GitHub
/// tracker. With `account`, a gh auth login on the tracker's host, the tracker's repository is
/// connected to that account first (checked as Connect checks it). The privacy guard refuses a
/// tracker more people can read than the repository (see [`super::guard::at_link`]), and the
/// tracker is checked with its account, before the mapping is kept. Settings' Change maps a
/// repository this way too.
pub async fn link_repo(
    profile: &Profile,
    tracker: &str,
    repo: &str,
    project: Option<&str>,
    account: Option<&str>,
) -> Result<RepoLinked> {
    link_repo_seen(
        profile,
        tracker,
        repo,
        project,
        account,
        &Cli::gh(),
        &super::guard::Live(profile),
    )
    .await
}

/// [`link_repo`], with `gh` checking `account` and `seen` reading who can read the tracker and
/// the repository.
pub(super) async fn link_repo_seen(
    profile: &Profile,
    tracker: &str,
    repo: &str,
    project: Option<&str>,
    account: Option<&str>,
    gh: &Cli,
    seen: &dyn super::guard::Visibility,
) -> Result<RepoLinked> {
    let default_host = github_host(profile).unwrap_or_else(|_| DEFAULT_HOST.to_owned());
    let tracker = TrackerRef::parse(tracker, &default_host)?;
    let repo = parse_repository(profile, repo, &default_host)?;
    // The GitHub repository whose issues the tracker uses, if it uses one.
    let issues = match &tracker {
        TrackerRef::Github { host, repo } => Some((host.clone(), repo.clone())),
        TrackerRef::Own if repo.host_kind() == RepoHost::Github => {
            Some((repo.host.clone(), repo.slug.clone()))
        }
        _ => None,
    };
    let project = project
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| match &tracker {
            TrackerRef::Github { host, .. } => parse_project(p, host),
            _ => {
                bail!("--project names a GitHub Project's board: give a GitHub repository's issues")
            }
        })
        .transpose()?;
    if let Some(login) = account.map(str::trim).filter(|l| !l.is_empty()) {
        let Some((host, slug)) = &issues else {
            bail!("--account is a GitHub account: give a GitHub repository's issues, or own");
        };
        let target = RepoRef {
            host: host.clone(),
            slug: slug.clone(),
        };
        let account = crate::repo_account::RepoAccount::GhAuth {
            user: login.to_owned(),
        };
        let checked = crate::repo_account::check_login(&target, account, gh).await?;
        let owner = profile.account_profile()?;
        crate::repo_account::keep_login(
            &owner.dir,
            &target,
            checked.account,
            &crate::repo_account::OsCredentialStore::new(owner.clone()),
        )?;
    }
    super::guard::at_link(&repo, &tracker, seen).await?;
    let mut linked = RepoLinked {
        repo: repo.clone(),
        tracker: tracker.clone(),
        github: None,
        boards: None,
    };
    if let Some((host, slug)) = &issues {
        let kept_project = match &tracker {
            TrackerRef::Github { .. } => RepoTrackers::load(profile)?
                .defined(&tracker)
                .and_then(|d| d.project.clone()),
            _ => None,
        };
        let (_, mut config) = Slot::for_repo(profile, slug, host, Slot::Main)?;
        if let Some(board) = project.clone().or(kept_project) {
            config.project = Some(board);
        }
        let creds = config.credentials(profile, gh).await?;
        linked.github = Some(Tracker::connect(Arc::new(GhApi::new(creds)), config).await?);
    }
    match &tracker {
        TrackerRef::Boards { project } => {
            linked.boards = Some(prepare_boards_link(profile, project, None).await?);
        }
        TrackerRef::Own if repo.host_kind() == RepoHost::AzureRepos => {
            let azure = crate::repo_account::AzureRepo::of_linked(&repo.host, &repo.slug)?;
            let project = format!("{BOARDS_PREFIX}{}/{}", azure.organization, azure.project);
            linked.boards = Some(prepare_boards_link(profile, &project, None).await?);
        }
        _ => {}
    }
    RepoTrackers::update(profile, |trackers| {
        trackers.map(repo, tracker, project);
        Ok(())
    })?;
    Ok(linked)
}

const DEFAULT_HOST: &str = crate::profile::DEFAULT_GITHUB_HOST;

/// A tracker and the repositories mapped to it, as `proofkin tracker list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedTracker {
    /// `host/owner/repo`, `ado:<organization>/<project>`, or a profile's link's label.
    pub tracker: String,
    /// The profile's link it is (`tracker`, `tasks tracker`), if it is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<&'static str>,
    /// Its GitHub Project's board, as `owner/number`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,
    /// The account it acts with (`host/login`), when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The repositories mapped to it (`host/owner/repo`).
    pub repos: Vec<String>,
}

/// A repository, its one tracker and its account, as `proofkin tracker list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListedRepo {
    /// `host/owner/repo`.
    pub repo: String,
    /// Its tracker: `own`, `off`, `host/owner/repo`, `ado:…`, the profile's link it falls to
    /// (`tracker`), or `none` when nothing tracks its runs.
    pub tracker: String,
    /// Whether that is a mapping of its own.
    pub mapped: bool,
    /// The account it is reached with (`host/login`), when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct TrackerList {
    pub trackers: Vec<ListedTracker>,
    pub repos: Vec<ListedRepo>,
}

/// Each of `profile`'s trackers with the repositories mapped to it, and each linked, connected or
/// mapped repository with its tracker and account.
pub fn list(profile: &Profile) -> Result<TrackerList> {
    let mapped = RepoTrackers::load(profile)?;
    let owner = profile.account_profile()?;
    let accounts = RepoAccounts::load(&owner.dir)?;
    let mut repos: Vec<RepoRef> = mapped.repos.iter().map(|m| m.repo.clone()).collect();
    let linked = crate::github::RepoStore::load(&profile.repos_path())?
        .repos
        .into_iter()
        .map(|linked| RepoRef {
            host: linked.host.to_ascii_lowercase(),
            slug: linked.slug,
        });
    let connected = accounts.accounts.iter().map(|c| RepoRef {
        host: c.repo.host.to_ascii_lowercase(),
        slug: c.repo.slug.clone(),
    });
    for repo in linked.chain(connected) {
        if !repos.iter().any(|r| same_repo(r, &repo)) {
            repos.push(repo);
        }
    }
    let account_of = |repo: &RepoRef| -> Option<String> {
        if let Some(account) = accounts
            .accounts
            .iter()
            .find(|c| same_repo(&c.repo, repo))
            .map(|c| &c.account)
        {
            return Some(format!("{}/{}", repo.host, account.login()));
        }
        let (host, user) = profile.github_account()?;
        (repo.host_kind() == RepoHost::Github && host.eq_ignore_ascii_case(&repo.host))
            .then(|| format!("{host}/{user}"))
    };
    let mut list = TrackerList::default();
    let mut links = Vec::new();
    for slot in [Slot::Main, Slot::Tasks] {
        if let Some(config) = TrackerConfig::load(&slot.path(profile))? {
            let issues = RepoRef {
                host: config.host.clone(),
                slug: config.repo.clone(),
            };
            list.trackers.push(ListedTracker {
                tracker: issues.to_string(),
                link: Some(slot.label()),
                board: config.project.as_ref().map(board_name),
                account: account_of(&issues),
                repos: Vec::new(),
            });
            links.push((slot, Some(config.host)));
        } else if let Some(link) = boards_link(profile, slot)? {
            list.trackers.push(ListedTracker {
                tracker: link.project.to_string(),
                link: Some(slot.label()),
                board: None,
                account: None,
                repos: Vec::new(),
            });
            links.push((slot, Some(crate::repo_account::AZURE_HOST.to_owned())));
        }
    }
    for defined in &mapped.trackers {
        let account = match &defined.tracker {
            TrackerRef::Github { host, repo } => account_of(&RepoRef {
                host: host.clone(),
                slug: repo.clone(),
            }),
            _ => None,
        };
        list.trackers.push(ListedTracker {
            tracker: defined.tracker.to_string(),
            link: None,
            board: defined.project.as_ref().map(board_name),
            account,
            repos: Vec::new(),
        });
    }
    // The main link tracks the runs of the repositories on its host with no mapping of their own.
    let main_host = links
        .iter()
        .find(|(slot, _)| *slot == Slot::Main)
        .and_then(|(_, host)| host.clone());
    for repo in repos {
        let (tracker, mapped_own) = match mapped.of_repo(&repo) {
            Some(tracker) => (tracker.to_string(), true),
            None => match &main_host {
                Some(host) if host.eq_ignore_ascii_case(&repo.host) => {
                    (Slot::Main.label().to_owned(), false)
                }
                _ => ("none".to_owned(), false),
            },
        };
        let shared = match mapped.of_repo(&repo) {
            Some(t @ (TrackerRef::Github { .. } | TrackerRef::Boards { .. })) => list
                .trackers
                .iter_mut()
                .find(|l| l.link.is_none() && l.tracker.eq_ignore_ascii_case(&t.to_string())),
            Some(_) => None,
            None if !mapped_own && tracker == Slot::Main.label() => list
                .trackers
                .iter_mut()
                .find(|l| l.link == Some(Slot::Main.label())),
            None => None,
        };
        if let Some(listed) = shared {
            listed.repos.push(repo.to_string());
        }
        list.repos.push(ListedRepo {
            account: account_of(&repo),
            repo: repo.to_string(),
            tracker,
            mapped: mapped_own,
        });
    }
    Ok(list)
}

fn board_name(project: &ProjectRef) -> String {
    format!("{}/{}", project.owner, project.number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo_account::{Connected, RepoAccount};
    use crate::tracker::guard::{Place, at_start, boards_place, problems_seen, run_place};
    use crate::tracker::testing::{
        Fake, Seen, connect, known, linked_profile, two_hosts_asked, two_hosts_gh,
    };
    use crate::tracker::tracking::{start_seen, start_with};

    const GHE: &str = "corp.ghe.com";

    fn repo(host: &str, slug: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: slug.into(),
        }
    }

    fn map(profile: &Profile, work: RepoRef, tracker: TrackerRef, project: Option<ProjectRef>) {
        RepoTrackers::update(profile, |trackers| {
            trackers.map(work, tracker, project);
            Ok(())
        })
        .unwrap();
    }

    /// A fake gh that has signed in `signed_in` (`{host: {login: token}}`).
    fn fake_gh(dir: &Path, signed_in: Value) -> Cli {
        std::fs::write(dir.join("signed-in.json"), signed_in.to_string()).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("repo_account_gh.cjs");
        Cli::with_program(
            "node",
            vec![
                script.display().to_string(),
                dir.join("gh.log").display().to_string(),
            ],
        )
    }

    /// Issue #3851: the profile's tracker is acme/app, but a plan that works in acme/docs is
    /// tracked there: Fix main first takes a bare number in it as of acme/docs, for the plan it
    /// looks for and for the merge hold. In a plan nothing tracks, a step's bare number is of the
    /// repository that step works in.
    #[test]
    fn a_live_plans_bare_issues_are_of_its_runs_tracker_or_its_steps_repository() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let linked = |name: &str| crate::github::Repo {
            name: name.into(),
            slug: format!("acme/{name}"),
            host: "github.com".into(),
            path: name.into(),
            branch: "main".into(),
        };
        let store = crate::github::RepoStore {
            repos: vec![linked("docs"), linked("site")],
        };
        store.save(&profile.repos_path()).unwrap();
        let docs = repo("github.com", "acme/docs");
        map(&profile, docs.clone(), TrackerRef::Own, None);
        let issues = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            crate::fix_main::live_issues(&profile, &plan, &[], &Default::default())
        };
        let of = |repo: &str, number: u64| (repo.to_owned(), number);

        let tracked = "track: #7\nfix @w1:docs issue=#8 Fix it";
        assert_eq!(issues(tracked), [of("acme/docs", 7), of("acme/docs", 8)]);
        let plan = Plan::parse(tracked).unwrap();
        assert_eq!(
            crate::fix_main::hold::tracked(&profile, &plan, &known(&docs)).as_deref(),
            Some("acme/docs#7")
        );
        assert_eq!(
            issues("fix @w1:site issue=#8 Fix it"),
            [of("acme/app", 8)],
            "acme/site is mapped to no tracker of its own"
        );
        assert_eq!(
            issues("track: off\nfix @w1:docs issue=#8 Fix it\nweb @w1:site issue=#9 Fix it"),
            [of("acme/docs", 8), of("acme/site", 9)]
        );
    }

    #[tokio::test]
    async fn own_on_a_ghe_host_tracks_the_run_there_with_that_hosts_account_and_assigns_it() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        let app = repo(GHE, "acme/app");
        // Two accounts on the GHE.com host: each repository uses its own.
        connect(&profile, app.clone(), "bob");
        connect(&profile, repo(GHE, "acme/api"), "carol");
        map(&profile, app.clone(), TrackerRef::Own, None);
        let plan = Plan::parse("do @worker:app Work on it").unwrap();

        let (store, config) = Slot::for_run(&profile, &plan, &known(&app))
            .unwrap()
            .unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        assert_eq!(
            (config.host.as_str(), config.repo.as_str()),
            (GHE, "acme/app")
        );
        assert_eq!(
            config.project, None,
            "github.com's board isn't on the GHE.com host"
        );
        assert!(
            super::super::boards::for_run(&profile, &plan, &known(&app))
                .unwrap()
                .is_none()
        );

        let gh = fake_gh(
            dir.path(),
            json!({ GHE: { "bob": "gh-bob-token", "carol": "gh-carol-token" } }),
        );
        let creds = config.credentials(&profile, &gh).await.unwrap();
        assert_eq!(
            (
                creds.host.as_str(),
                creds.user.as_str(),
                creds.token.as_str()
            ),
            (GHE, "bob", "gh-bob-token"),
            "the GHE.com host's account mapped to the repository, not the profile's"
        );

        // GitHub on that host answers as bob: the run's issues are made there, assigned to bob.
        let fake = Arc::new(Fake {
            viewer: Some(("U7", "bob")),
            ..Fake::default()
        });
        let tracking = start_with(fake.clone(), config, &plan, "r1", "boss", Some(store))
            .await
            .unwrap();
        assert_eq!(tracking.tracked.repo.as_deref(), Some("acme/app"));
        let created = fake.calls("createIssue");
        assert_eq!(created.len(), 2);
        assert!(
            created.iter().all(|c| c["assigneeIds"] == json!(["U7"])),
            "{created:?}"
        );
    }

    #[tokio::test]
    async fn a_shared_tracker_mapped_to_two_repositories_tracks_the_runs_of_both() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        let shared = TrackerRef::parse("corp.ghe.com/acme/tracking", "github.com").unwrap();
        let board = ProjectRef {
            owner: "acme".into(),
            number: 3,
        };
        let (app, api) = (repo(GHE, "acme/app"), repo(GHE, "acme/api"));
        map(&profile, app.clone(), shared.clone(), Some(board.clone()));
        // Mapped again without a board, the tracker keeps the one it was defined with.
        map(&profile, api.clone(), shared.clone(), None);
        // One account for the tracker's repository, another for the work repositories.
        connect(&profile, repo(GHE, "acme/tracking"), "bob");
        connect(&profile, app.clone(), "carol");
        connect(&profile, api.clone(), "carol");
        let saved = RepoTrackers::load(&profile).unwrap();
        assert_eq!(saved.trackers.len(), 1, "the tracker is defined once");

        let gh = fake_gh(dir.path(), json!({ GHE: { "bob": "gh-bob-token" } }));
        for work in [&app, &api] {
            let plan = Plan::parse("do @worker:app Work on it").unwrap();
            let (store, config) = Slot::for_run(&profile, &plan, &known(work))
                .unwrap()
                .unwrap();
            assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
            assert_eq!(
                (config.host.as_str(), config.repo.as_str()),
                (GHE, "acme/tracking"),
                "{work}"
            );
            assert_eq!(config.project.as_ref(), Some(&board), "{work}");
            let creds = config.credentials(&profile, &gh).await.unwrap();
            assert_eq!((creds.host.as_str(), creds.user.as_str()), (GHE, "bob"));
        }

        let listed = list(&profile).unwrap();
        let tracker = listed
            .trackers
            .iter()
            .find(|t| t.tracker == "corp.ghe.com/acme/tracking")
            .unwrap();
        assert_eq!(
            tracker.repos,
            ["corp.ghe.com/acme/app", "corp.ghe.com/acme/api"]
        );
        assert_eq!(tracker.board.as_deref(), Some("acme/3"));
        assert_eq!(tracker.account.as_deref(), Some("corp.ghe.com/bob"));
        let app_row = listed
            .repos
            .iter()
            .find(|r| r.repo == "corp.ghe.com/acme/app")
            .unwrap();
        assert_eq!(app_row.tracker, "corp.ghe.com/acme/tracking");
        assert_eq!(app_row.account.as_deref(), Some("corp.ghe.com/carol"));

        // Moving one repository to off leaves the other on the shared tracker.
        map(&profile, api.clone(), TrackerRef::Off, None);
        let plan = Plan::parse("do @worker:app Work on it").unwrap();
        assert!(
            Slot::for_run(&profile, &plan, &known(&api))
                .unwrap()
                .is_none()
        );
        assert!(
            super::super::boards::for_run(&profile, &plan, &known(&api))
                .unwrap()
                .is_none()
        );
        assert!(
            Slot::for_run(&profile, &plan, &known(&app))
                .unwrap()
                .is_some()
        );
        // An Azure Boards tracker takes the run to Azure Boards.
        map(
            &profile,
            api.clone(),
            TrackerRef::parse("ado:acme/shop", "github.com").unwrap(),
            None,
        );
        assert!(
            Slot::for_run(&profile, &plan, &known(&api))
                .unwrap()
                .is_none()
        );
        let link = super::super::boards::for_run(&profile, &plan, &known(&api))
            .unwrap()
            .unwrap();
        assert_eq!(link.project.to_string(), "ado:acme/shop");
    }

    #[tokio::test]
    async fn the_existing_link_keeps_tracking_repositories_on_its_host_with_no_mapping() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        let plan = Plan::parse("do @worker:proofkin Work on it").unwrap();
        let proofkin = repo("github.com", "mcbelton/proofkin");
        for work in [known(&proofkin), WorkRepos::default()] {
            let (store, config) = Slot::for_run(&profile, &plan, &work).unwrap().unwrap();
            assert_eq!(store, OpenRuns::Linked(profile.tracker_path()), "{work:?}");
            assert_eq!(config, crate::tracker::testing::config(), "{work:?}");
            assert_eq!(
                tracker_account(&profile, &config.host, &config.repo).unwrap(),
                TrackerAccount::Profile,
                "the profile's GitHub account, as before"
            );
        }
        // A repository on another host with no mapping isn't tracked in it.
        let elsewhere = repo(GHE, "acme/app");
        assert!(
            Slot::for_run(&profile, &plan, &known(&elsewhere))
                .unwrap()
                .is_none()
        );
        assert!(
            super::super::boards::for_run(&profile, &plan, &known(&elsewhere))
                .unwrap()
                .is_none()
        );
        // Nor can a tracker act on a host the owner has no account on.
        let err = tracker_account(&profile, GHE, "acme/app")
            .unwrap_err()
            .to_string();
        assert!(err.contains("has no account on corp.ghe.com"), "{err}");

        let listed = list(&profile).unwrap();
        assert_eq!(listed.trackers[0].tracker, "github.com/acme/app");
        assert_eq!(listed.trackers[0].link, Some("tracker"));
        assert_eq!(
            listed.trackers[0].account.as_deref(),
            Some("github.com/alice")
        );

        // The privacy guard is on for the link as for any tracker: a public repository's run
        // passes it, and a private one's is refused.
        let place = run_place(&profile, &plan, &known(&proofkin))
            .unwrap()
            .unwrap();
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/mcbelton/proofkin", Readers::Public),
        ]);
        at_start(&profile, &plan, &place, &known(&proofkin), &seen)
            .await
            .unwrap();
        seen.set("github.com/mcbelton/proofkin", Readers::Private);
        let err = at_start(&profile, &plan, &place, &known(&proofkin), &seen)
            .await
            .unwrap_err();
        assert_eq!(
            crate::tracker::refused(&err).unwrap().code,
            "tracker_readers"
        );
    }

    #[test]
    fn the_plans_tracker_names_a_repository_on_a_ghe_host() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        let plan =
            Plan::parse("tracker: corp.ghe.com/acme/tracking\ntrack: #3\ndo @worker Work on it")
                .unwrap();
        assert_eq!(plan.tracking_repo(), Some("acme/tracking"));
        assert_eq!(plan.tracking_host(), Some(GHE));
        // The plan's tracker: comes before the work repository's mapping.
        let app = repo(GHE, "acme/app");
        map(&profile, app.clone(), TrackerRef::Off, None);
        let (store, config) = Slot::for_run(&profile, &plan, &known(&app))
            .unwrap()
            .unwrap();
        assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
        assert_eq!(
            (config.host.as_str(), config.repo.as_str()),
            (GHE, "acme/tracking")
        );
        assert_eq!(config.project, None);
        check_plan(&profile, &plan, &known(&app)).unwrap();
        let same = Plan::parse(
            "tracker: corp.ghe.com/acme/tracking\ntrack: acme/tracking#3\ndo @worker Do it",
        )
        .unwrap();
        same.check_issues(None).unwrap();
    }

    const SHOP: &str = "project: shop
web @dev:web issue=#7 Show the orders
api @dev:api Add the orders endpoint
";

    /// dev, connected, whose folders web and api are linked to acme/web and acme/api on GHE.
    fn dev() -> PeerInfo {
        crate::project::tests::peer(
            "dev",
            &[
                ("web", "corp.ghe.com/acme/web"),
                ("api", "corp.ghe.com/acme/api"),
            ],
        )
    }

    /// The host and repository of the GitHub tracker of `plan`'s run in `repos`, which its bare
    /// issue numbers name too.
    fn tracked_in(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> (String, String) {
        let (_, config) = Slot::for_run(profile, plan, repos).unwrap().unwrap();
        assert!(
            super::super::boards::for_run(profile, plan, repos)
                .unwrap()
                .is_none()
        );
        let named = plans_repository(profile, plan, repos).unwrap();
        assert_eq!(named.as_deref(), Some(config.repo.as_str()));
        (config.host, config.repo)
    }

    fn on(host: &str, repo: &str) -> (String, String) {
        (host.to_owned(), repo.to_owned())
    }

    #[tokio::test]
    async fn a_projects_run_in_two_ghe_repositories_is_tracked_there_with_their_account_and_checks_out()
     {
        let dir = tempfile::tempdir().unwrap();
        // The profile is on github.com, and its tracker link too.
        let profile = linked_profile(&dir.path().join("profiles"));
        for slug in ["acme/web", "acme/api"] {
            connect(&profile, repo(GHE, slug), "bob");
        }
        let gh = fake_gh(dir.path(), json!({ GHE: { "bob": "gh-bob-token" } }));
        let seen = Seen::new(&[
            ("corp.ghe.com/acme/web", Readers::Private),
            ("corp.ghe.com/acme/api", Readers::Private),
        ]);
        // A bare number could be in either repository (see issue_refs.rs).
        let plan = Plan::parse(&SHOP.replace("#7", "acme/web#7")).unwrap();
        let squads = SquadStore::default();
        // Named with their host, or as their linked folders report it.
        for repos in [
            ["corp.ghe.com/acme/web", "corp.ghe.com/acme/api"],
            ["acme/web", "acme/api"],
        ] {
            crate::project::tests::save_shop(&profile, &repos, None);
            let works = work_repositories(&profile, &plan, &[dev()], &squads);
            assert_eq!(works.known.len(), 2, "{works:?}");
            assert_eq!(tracked_in(&profile, &plan, &works), on(GHE, "acme/web"));
            let (_, config) = Slot::for_run(&profile, &plan, &works).unwrap().unwrap();
            assert_eq!(
                config.project, None,
                "github.com's board isn't on that host"
            );
            let creds = config.credentials(&profile, &gh).await.unwrap();
            assert_eq!(
                (creds.host.as_str(), creds.user.as_str()),
                (GHE, "bob"),
                "{repos:?}"
            );

            // The plan check passes, and so does the guard as the run starts.
            check_plan(&profile, &plan, &works).unwrap();
            assert_eq!(
                problems_seen(&profile, &plan, None, &works, &seen).await,
                [],
                "{repos:?}"
            );
            let place = run_place(&profile, &plan, &works).unwrap().unwrap();
            at_start(&profile, &plan, &place, &works, &seen)
                .await
                .unwrap();
        }
    }

    #[test]
    fn a_projects_bare_first_repository_is_on_the_host_its_folder_was_recorded_on_else_the_profiles()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        crate::project::tests::save_shop(&profile, &["acme/web", "acme/api"], None);
        let plan = Plan::parse(SHOP).unwrap();
        // dev is offline, and the profile has no record of its folders.
        let works = work_repositories(&profile, &plan, &[], &SquadStore::default());
        assert_eq!(
            tracked_in(&profile, &plan, &works),
            on("github.com", "acme/web")
        );
        let store = crate::github::RepoStore {
            repos: vec![crate::github::Repo {
                name: "web".into(),
                slug: "acme/web".into(),
                host: GHE.into(),
                path: "web".into(),
                branch: "main".into(),
            }],
        };
        store.save(&profile.repos_path()).unwrap();
        let works = work_repositories(&profile, &plan, &[], &SquadStore::default());
        assert_eq!(tracked_in(&profile, &plan, &works), on(GHE, "acme/web"));
    }

    #[tokio::test]
    async fn a_projects_bare_first_repository_whose_folder_is_offline_is_on_the_host_known_for_it()
    {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        crate::project::tests::save_shop(&profile, &["acme/web", "acme/api"], None);
        let plan = Plan::parse("project: shop\napi @ops:api Add the orders endpoint").unwrap();
        // The peer that shares acme/web is offline, and the profile has no record of it.
        let ops = |repo: &str| [crate::project::tests::peer("ops", &[("api", repo)])];
        let works =
            |peers: &[PeerInfo]| work_repositories(&profile, &plan, peers, &SquadStore::default());
        let on_ghe = ops("corp.ghe.com/acme/api");

        // The run works only on GHE: so is its tracker, and the guard allows it.
        let ghe = works(&on_ghe);
        assert_eq!(tracked_in(&profile, &plan, &ghe), on(GHE, "acme/web"));
        let seen = Seen::new(&[
            ("corp.ghe.com/acme/web", Readers::Private),
            ("corp.ghe.com/acme/api", Readers::Private),
        ]);
        let api = repo(GHE, "acme/api");
        let problems = problems_seen(&profile, &plan, Some(&api), &ghe, &seen).await;
        assert_eq!(problems, []);

        // An account for acme/web itself says more than where the run's other repositories are.
        connect(&profile, repo(GHE, "acme/web"), "bob");
        let public = works(&ops("github.com/acme/api"));
        assert_eq!(tracked_in(&profile, &plan, &public), on(GHE, "acme/web"));
        // With acme/web named on two hosts, the run's repositories settle which, else it is asked.
        map(
            &profile,
            repo("github.com", "acme/web"),
            TrackerRef::Own,
            None,
        );
        assert_eq!(
            tracked_in(&profile, &plan, &works(&on_ghe)),
            on(GHE, "acme/web")
        );
        let err = of_project(&profile, &plan, &works(&[])).unwrap_err();
        assert!(
            err.to_string()
                .contains("as corp.ghe.com/acme/web or github.com/acme/web"),
            "{err:#}"
        );
    }

    #[test]
    fn a_project_with_no_tracker_is_said_to_be_tracked_where_its_first_repository_is_mapped() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let shop = |repos: &[&str], tracker: Option<&str>| {
            crate::project::tests::save_shop(&profile, repos, tracker);
            let store = crate::project::ProjectStore::load(&profile.projects_path()).unwrap();
            store.find("shop").unwrap().clone()
        };
        let hosted = shop(&["corp.ghe.com/acme/web", "corp.ghe.com/acme/api"], None);
        let named = shop(&["corp.ghe.com/acme/web"], Some("acme/tasks"));
        let bare = shop(&["acme/web", "acme/api"], None);
        let said = |project, peers: &[PeerInfo]| project_tracked_in(&profile, project, peers);
        assert_eq!(said(&hosted, &[]), "corp.ghe.com/acme/web");

        let web = repo(GHE, "acme/web");
        for (tracker, hosted_in, bare_in) in [
            (
                "corp.ghe.com/acme/tracking",
                "corp.ghe.com/acme/tracking",
                "corp.ghe.com/acme/tracking",
            ),
            ("ado:acme/shop", "ado:acme/shop", "ado:acme/shop"),
            ("own", "corp.ghe.com/acme/web", "acme/web"),
            (
                "off",
                "no tracker (corp.ghe.com/acme/web is mapped to off)",
                "no tracker (acme/web is mapped to off)",
            ),
        ] {
            let tracker = TrackerRef::parse(tracker, "github.com").unwrap();
            map(&profile, web.clone(), tracker, None);
            assert_eq!(said(&hosted, &[]), hosted_in);
            assert_eq!(said(&bare, &[dev()]), bare_in);
            assert_eq!(said(&named, &[]), "acme/tasks", "the tracker it names");
        }
        // Its folder is linked to the one on github.com, which has no mapping.
        let public = crate::project::tests::peer("dev", &[("web", "github.com/acme/web")]);
        assert_eq!(said(&bare, &[public]), "acme/web");
    }

    #[test]
    fn a_project_with_no_tracker_is_tracked_as_its_first_repository_is_mapped() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        // acme/web was given first, though acme/api lands first.
        let given = ["corp.ghe.com/acme/web", "corp.ghe.com/acme/api"].map(str::to_owned);
        let shop = crate::project::Project::new("shop", &given, &given[1..], None).unwrap();
        assert_eq!(shop.repos[0], given[1]);
        crate::project::ProjectStore::update(&profile.projects_path(), |store| {
            store.set(shop);
            Ok(())
        })
        .unwrap();
        let plan = Plan::parse(SHOP).unwrap();
        let works = work_repositories(&profile, &plan, &[dev()], &SquadStore::default());
        let board = ProjectRef {
            owner: "acme".into(),
            number: 3,
        };
        let web = repo(GHE, "acme/web");
        let shared = TrackerRef::parse("corp.ghe.com/acme/tracking", "github.com").unwrap();
        map(&profile, web.clone(), shared, Some(board.clone()));
        assert_eq!(
            tracked_in(&profile, &plan, &works),
            on(GHE, "acme/tracking")
        );
        let (_, config) = Slot::for_run(&profile, &plan, &works).unwrap().unwrap();
        assert_eq!(config.project, Some(board));

        // Mapped to off, nothing tracks it: not the profile's link either.
        map(&profile, web, TrackerRef::Off, None);
        assert!(run_place(&profile, &plan, &works).unwrap().is_none());
        assert_eq!(plans_repository(&profile, &plan, &works).unwrap(), None);
    }

    #[tokio::test]
    async fn a_projects_tracker_is_on_the_host_it_names_and_a_plans_own_tracker_wins() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        connect(&profile, repo(GHE, "acme/tasks"), "carol");
        connect(&profile, repo(GHE, "acme/web"), "bob");
        let repos = ["corp.ghe.com/acme/web", "corp.ghe.com/acme/api"];
        let read = |header: &str| {
            let plan = Plan::parse(&format!("{header}{SHOP}")).unwrap();
            let works = work_repositories(&profile, &plan, &[dev()], &SquadStore::default());
            (plan, works)
        };
        let of = |header: &str| {
            let (plan, works) = read(header);
            check_plan(&profile, &plan, &works).unwrap();
            (tracked_in(&profile, &plan, &works), plan, works)
        };

        crate::project::tests::save_shop(&profile, &repos, Some("Corp.GHE.com/acme/tasks"));
        let (place, plan, works) = of("");
        assert_eq!(place, on(GHE, "acme/tasks"));
        let (_, config) = Slot::for_run(&profile, &plan, &works).unwrap().unwrap();
        let gh = fake_gh(
            dir.path(),
            json!({ GHE: { "bob": "gh-bob-token", "carol": "gh-carol-token" } }),
        );
        let creds = config.credentials(&profile, &gh).await.unwrap();
        assert_eq!(creds.user, "carol", "the account mapped to the tracker");

        assert_eq!(
            of("tracker: corp.ghe.com/acme/web\n").0,
            on(GHE, "acme/web")
        );
        let (plan, works) = read("track: acme/other#3\n");
        assert_eq!(
            tracked_in(&profile, &plan, &works),
            on("github.com", "acme/other")
        );
        // The step's bare #7 stays the project's tracker's, on a host that run can't reach.
        let err = check_plan(&profile, &plan, &works).unwrap_err();
        assert!(
            format!("{err:#}").contains(
                "issue=#7 is corp.ghe.com/acme/tasks#7, but the run is tracked in \
                 github.com/acme/other"
            ),
            "{err:#}"
        );
        // A bare tracker stays on the profile's host.
        crate::project::tests::save_shop(&profile, &repos, Some("acme/tasks"));
        assert_eq!(of("").0, on("github.com", "acme/tasks"));
    }

    #[test]
    fn a_projects_run_is_tracked_in_the_azure_boards_it_names_or_its_first_repositorys() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let ado = "https://dev.azure.com/acme/shop/_git/web";
        let text = SHOP.replace(" issue=#7", "");
        let named = Plan::parse(&text.replace("project: shop", "tracker: ado:acme/shop")).unwrap();
        let line = super::super::boards::for_plan(&profile, &named)
            .unwrap()
            .unwrap();
        for (repos, tracker) in [
            (["acme/web", "acme/api"], Some("ado:acme/shop")),
            ([ado, "acme/api"], None),
        ] {
            crate::project::tests::save_shop(&profile, &repos, tracker);
            let plan = Plan::parse(&text).unwrap();
            let works = work_repositories(&profile, &plan, &[], &SquadStore::default());
            let link = super::super::boards::for_run(&profile, &plan, &works)
                .unwrap()
                .unwrap();
            assert_eq!(link, line, "as a plan's tracker: ado: line: {repos:?}");
            assert!(Slot::for_run(&profile, &plan, &works).unwrap().is_none());
            assert_eq!(plans_repository(&profile, &plan, &works).unwrap(), None);
            check_plan(&profile, &plan, &works).unwrap();
            // A bare issue number names no work item there.
            let err = check_plan(&profile, &Plan::parse(SHOP).unwrap(), &works).unwrap_err();
            assert!(
                err.to_string()
                    .starts_with("the run is tracked in Azure Boards (ado:acme/shop)"),
                "{err:#}"
            );
        }
    }

    #[tokio::test]
    async fn a_projects_waits_are_read_on_its_trackers_host_with_the_account_there() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        connect(&profile, repo(GHE, "acme/web"), "bob");
        crate::project::tests::save_shop(&profile, &["corp.ghe.com/acme/web"], None);
        let plan = Plan::parse(&format!("wait: #7\n{SHOP}")).unwrap();
        let works = work_repositories(&profile, &plan, &[dev()], &SquadStore::default());
        let tracker = super::super::plans_tracker(&profile, &plan, &works)
            .unwrap()
            .unwrap();
        assert_eq!(tracker, repo(GHE, "acme/web"));
        let gh = fake_gh(dir.path(), json!({ GHE: { "bob": "gh-bob-token" } }));
        let creds = wait_credentials(&profile, Some(&tracker), &tracker.slug, &gh)
            .await
            .unwrap();
        assert_eq!(
            (
                creds.host.as_str(),
                creds.user.as_str(),
                creds.token.as_str()
            ),
            (GHE, "bob", "gh-bob-token"),
            "not github.com/acme/web's issue 7, with the profile's account"
        );
    }

    /// The first repository of a project with no tracker was connected after another of its Azure
    /// DevOps project: its own account reaches the Azure Boards, also as the run goes on.
    #[test]
    fn a_projects_implicit_azure_boards_are_reached_with_its_first_repositorys_account() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        for (name, user) in [("api", "alice@example.com"), ("web", "bob@example.com")] {
            let mut accounts = RepoAccounts::load(&profile.dir).unwrap();
            accounts.accounts.push(Connected {
                repo: repo(
                    crate::repo_account::AZURE_HOST,
                    &format!("acme/shop/{name}"),
                ),
                account: RepoAccount::AzLogin { user: user.into() },
            });
            write_atomic(
                &RepoAccounts::path(&profile.dir),
                &serde_json::to_vec_pretty(&accounts).unwrap(),
            )
            .unwrap();
        }
        let text = SHOP.replace(" issue=#7", "");
        let tracked = TrackedRun {
            repo: Some("ado:acme/shop".into()),
            ..TrackedRun::default()
        };
        let urls =
            ["web", "api"].map(|name| format!("https://dev.azure.com/acme/shop/_git/{name}"));
        let urls = [urls[0].as_str(), urls[1].as_str()];
        for (tracker, user) in [
            (None, "bob@example.com"),
            (Some("ado:acme/shop"), "alice@example.com"),
        ] {
            crate::project::tests::save_shop(&profile, &urls, tracker);
            let plan = Plan::parse(&text).unwrap();
            let works = work_repositories(&profile, &plan, &[], &SquadStore::default());
            let starts = run_place(&profile, &plan, &works).unwrap().unwrap();
            let goes_on = boards_place(&profile, &plan, &tracked, &works).unwrap();
            for place in [starts, goes_on] {
                let Place::Boards { project, repo } = place else {
                    panic!("{place}")
                };
                assert_eq!(repo, boards_repo(&profile, &plan, &works, &project));
                let used =
                    super::super::boards::connected_in(&profile, &project, repo.as_ref()).unwrap();
                assert_eq!(used.account.login(), user, "{tracker:?}");
            }
        }
    }

    #[tokio::test]
    async fn the_guard_refuses_a_projects_tracker_on_another_host_than_its_repositories() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        // A bare tracker is on the profile's host, github.com: private there, but not on theirs.
        let repos = ["corp.ghe.com/acme/web", "corp.ghe.com/acme/api"];
        crate::project::tests::save_shop(&profile, &repos, Some("acme/tasks"));
        let plan = Plan::parse(SHOP).unwrap();
        let works = work_repositories(&profile, &plan, &[dev()], &SquadStore::default());
        let seen = Seen::new(&[
            ("github.com/acme/tasks", Readers::Private),
            ("corp.ghe.com/acme/web", Readers::Private),
            ("corp.ghe.com/acme/api", Readers::Private),
        ]);
        let problems = problems_seen(&profile, &plan, None, &works, &seen).await;
        assert_eq!(problems[0].code, Some("tracker_host"), "{problems:?}");
        assert!(problems[0].error);
        let info = PlanInfo {
            repos: works,
            ..PlanInfo::default()
        };
        let err = start_seen(&profile, &plan, "r1", "boss", &info, &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(crate::tracker::refused(&err).unwrap().code, "tracker_host");
    }

    #[test]
    fn trackers_and_repositories_are_read_strictly() {
        let gh = "github.com";
        assert_eq!(TrackerRef::parse(" OWN ", gh).unwrap(), TrackerRef::Own);
        assert_eq!(TrackerRef::parse("off", gh).unwrap(), TrackerRef::Off);
        assert_eq!(
            TrackerRef::parse("acme/app", gh).unwrap().to_string(),
            "github.com/acme/app"
        );
        assert_eq!(
            TrackerRef::parse("https://Corp.GHE.com/acme/app", gh)
                .unwrap()
                .to_string(),
            "corp.ghe.com/acme/app"
        );
        assert_eq!(
            TrackerRef::parse("ado:acme/shop", gh).unwrap().to_string(),
            "ado:acme/shop"
        );
        for bad in ["acme", "a/b/c/d", "ado:acme", "own it"] {
            assert!(TrackerRef::parse(bad, gh).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn two_accounts_on_one_host_each_have_their_own_repositories_and_each_tracker_acts_with_its_own()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        let (app, api) = (repo(GHE, "acme/app"), repo(GHE, "acme/api"));
        connect(&profile, app.clone(), "bob");
        connect(&profile, api.clone(), "carol");
        map(&profile, app.clone(), TrackerRef::Own, None);
        map(&profile, api.clone(), TrackerRef::Own, None);

        let settings = crate::repo_settings::read(&profile, &[], None).unwrap();
        let ghe = settings.hosts.iter().find(|h| h.host == GHE).unwrap();
        let owned: Vec<(&str, Vec<String>)> = ghe
            .accounts
            .iter()
            .map(|a| (a.login.as_str(), a.repos.clone()))
            .collect();
        assert_eq!(
            owned,
            [
                ("bob", vec!["corp.ghe.com/acme/app".to_owned()]),
                ("carol", vec!["corp.ghe.com/acme/api".to_owned()]),
            ]
        );
        assert!(ghe.accounts.iter().all(|a| !a.default));
        for (work, user) in [(&app, "bob"), (&api, "carol")] {
            let row = settings
                .repos
                .iter()
                .find(|r| r.repo == work.to_string())
                .unwrap();
            assert_eq!(row.account, Some(RepoAccount::GhAuth { user: user.into() }));
            assert_eq!((row.tracker.as_str(), row.tracker_mapped), ("own", true));
        }

        let gh = fake_gh(
            dir.path(),
            json!({ GHE: { "bob": "gh-bob-token", "carol": "gh-carol-token" } }),
        );
        let plan = Plan::parse("do @worker:app Work on it").unwrap();
        for (work, user, token) in [
            (&app, "bob", "gh-bob-token"),
            (&api, "carol", "gh-carol-token"),
        ] {
            let (_, config) = Slot::for_run(&profile, &plan, &known(work))
                .unwrap()
                .unwrap();
            assert_eq!(config.repo, work.slug);
            let creds = config.credentials(&profile, &gh).await.unwrap();
            assert_eq!(
                (
                    creds.host.as_str(),
                    creds.user.as_str(),
                    creds.token.as_str()
                ),
                (GHE, user, token),
                "{work}'s tracker acts with {work}'s account"
            );
        }
    }

    #[tokio::test]
    async fn a_trackers_issues_of_other_repositories_are_read_with_their_own_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        connect(&profile, repo("github.com", "acme/docs"), "bob");
        let issues = |title: &str| json!({ "visibility": "PRIVATE", "issues": { "10": { "title": title, "body": "" } } });
        let hosts = json!({ "github.com": {
            "accounts": { "alice": "gh-token", "bob": "bob-token" },
            "repos": {
                "acme/app": issues("App"),
                "acme/docs": issues("Docs"),
                "acme/site": issues("Site"),
            },
        } });
        std::fs::write(dir.path().join("hosts.json"), hosts.to_string()).unwrap();
        let gh = two_hosts_gh(dir.path());
        let mut config = TrackerConfig::load(&profile.tracker_path())
            .unwrap()
            .unwrap();
        config.project = None;
        let creds = config.credentials(&profile, &gh).await.unwrap();
        let api = GhApi::with_cli(creds, gh).with_accounts_of(&profile);
        let tracker = Tracker::connect(Arc::new(api), config).await.unwrap();
        // acme/site is connected to none, so the profile's account reads it, as the tracker's.
        for (slug, title) in [
            ("acme/app", "App"),
            ("acme/docs", "Docs"),
            ("acme/site", "Site"),
        ] {
            let found = tracker.issues_in(slug, &[10]).await.unwrap();
            assert_eq!(found[&10].title, title);
        }
        let tokens: Vec<String> = two_hosts_asked(dir.path())
            .into_iter()
            .map(|(_, token)| token)
            .collect();
        assert_eq!(tokens, ["gh-token", "gh-token", "bob-token", "gh-token"]);
    }

    #[tokio::test]
    async fn a_trackers_account_never_reaches_a_repository_connected_to_none_on_another_host() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        connect(&profile, repo(GHE, "acme/tasks"), "bob");
        let issues = |title: &str| json!({ "visibility": "PRIVATE", "issues": { "10": { "title": title, "body": "" } } });
        let hosts = json!({ GHE: {
            "accounts": { "bob": "bob-token" },
            "repos": { "acme/tasks": issues("Tasks"), "acme/vault": issues("Vault") },
        } });
        std::fs::write(dir.path().join("hosts.json"), hosts.to_string()).unwrap();
        let gh = two_hosts_gh(dir.path());
        let mut config = TrackerConfig::load(&profile.tracker_path())
            .unwrap()
            .unwrap();
        (config.host, config.repo) = (GHE.into(), "acme/tasks".into());
        config.project = None;
        let creds = config.credentials(&profile, &gh).await.unwrap();
        let api = GhApi::with_cli(creds, gh).with_accounts_of(&profile);
        let tracker = Tracker::connect(Arc::new(api), config).await.unwrap();
        let found = tracker.issues_in("acme/tasks", &[10]).await.unwrap();
        assert_eq!(found[&10].title, "Tasks");

        let asked = two_hosts_asked(dir.path());
        for _ in 0..2 {
            let err = tracker.issues_in("acme/vault", &[10]).await.err().unwrap();
            let err = format!("{err:#}");
            assert!(
                err.contains("corp.ghe.com/acme/vault has no account on corp.ghe.com"),
                "{err}"
            );
        }
        assert_eq!(two_hosts_asked(dir.path()), asked);
    }

    #[tokio::test]
    async fn a_private_repositorys_tracker_changed_to_a_public_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(&dir.path().join("profiles"));
        let docs = repo("github.com", "acme/docs");
        map(&profile, docs.clone(), TrackerRef::Own, None);
        let seen = Seen::new(&[
            ("github.com/acme/docs", Readers::Private),
            ("github.com/acme/site", Readers::Public),
            ("github.com/acme/team", Readers::Internal),
            ("github.com/acme/vault", Readers::Private),
            ("ado:acme/shop", Readers::Public),
        ]);
        // Nothing here gets as far as asking gh.
        let gh = Cli::with_program("no-gh-here", Vec::new());
        let change = |tracker: &'static str| {
            link_repo_seen(
                &profile,
                tracker,
                "github.com/acme/docs",
                None,
                None,
                &gh,
                &seen,
            )
        };

        let err = change("acme/site").await.err().unwrap().to_string();
        assert_eq!(
            err,
            "github.com/acme/docs is private, but github.com/acme/site is public: more people \
             could read its runs there than can read the repository. Map it to its own issues \
             (proofkin tracker link own --repo github.com/acme/docs), to a tracker no more people \
             can read, or to off"
        );
        let err = change("acme/team").await.err().unwrap().to_string();
        assert!(
            err.contains("but github.com/acme/team is internal"),
            "{err}"
        );
        let err = change("ado:acme/shop").await.err().unwrap().to_string();
        assert!(err.contains("but ado:acme/shop is public"), "{err}");
        let err = change("acme/unread").await.err().unwrap();
        assert!(
            format!("{err:#}").starts_with(
                "couldn't check who can read github.com/acme/unread, so github.com/acme/docs \
                 isn't mapped to it"
            ),
            "{err:#}"
        );
        assert_eq!(
            RepoTrackers::load(&profile).unwrap().of_repo(&docs),
            Some(&TrackerRef::Own),
            "a refused change keeps the tracker it had"
        );

        // A private tracker passes the guard, and off needs no check.
        let vault = TrackerRef::parse("acme/vault", "github.com").unwrap();
        crate::tracker::guard::at_link(&docs, &vault, &seen)
            .await
            .unwrap();
        change("off").await.unwrap();
        assert_eq!(
            RepoTrackers::load(&profile).unwrap().of_repo(&docs),
            Some(&TrackerRef::Off)
        );
    }
}
