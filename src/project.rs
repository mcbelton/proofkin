//! Projects of one or more repositories (#1158). An app is often several repositories: a web
//! frontend, an API, workers, infrastructure. A project links them, names the tracker its
//! plans are tracked in, and the order their changes land in (the API before the web app
//! that calls it). A repository names its host (`host/owner/repo`, or an Azure Repos URL), or
//! is `owner/repo` on any host (#4183). A plan is in one with `project: NAME` (see
//! [`crate::plan::FORMAT`]):
//!
//! - its run is tracked in the project's tracker, unless the plan names another;
//! - the drafter and the lead get the project's repositories in their order, with the
//!   folders linked to each ([`prompt_text`]), so each step goes to the right repository;
//! - its pull requests merge in the project's order ([`hold`]): one in a repository that
//!   lands later waits until the plan's pull requests in those that land before it merge,
//!   and each repository's merge queue keeps the order its pull requests became ready in.
//!
//! A profile keeps its projects in `projects.json`. They aren't GitHub Projects, the boards a
//! tracker adds its issues to (`proofkin tracker link --project`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::agent::PeerInfo;
use crate::owner_keeps::{KeepsChange, OwnerKeeps};
use crate::plan::{Plan, Problem, SquadStore, Step, StepState, Target};
use crate::profile::Profile;
use crate::repo_account::{AzureRepo, RepoHost};
use crate::shares::ShareInfo;

/// The most repositories a project links.
pub const MAX_REPOS: usize = 20;

/// The host [`Named::given`] parses a repository with, to tell one that names none: no
/// repository can name it, as a host has a dot.
const ANY_HOST: &str = "any-host";

/// A repository as a project names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Named {
    /// None when it names none: it is the repository of its slug on any host.
    pub(crate) host: Option<String>,
    /// `owner/repo`, or `organization/project/repository` on Azure Repos.
    pub(crate) slug: String,
}

impl Named {
    fn bare(slug: &str) -> Self {
        Self {
            host: None,
            slug: slug.to_owned(),
        }
    }

    /// The repository `text` names, in the forms `proofkin tracker link --repo` takes.
    fn given(text: &str) -> Result<Self> {
        let unknown = || {
            anyhow!(
                "{text:?} isn't a repository: write owner/repo, host/owner/repo or an Azure \
                 Repos URL (https://dev.azure.com/<organization>/<project>/_git/<repository>)"
            )
        };
        let repo = match crate::tracker::parse_named_repository(text, ANY_HOST) {
            Ok(repo) => repo,
            Err(e) if RepoHost::of_remote(text) == RepoHost::AzureRepos => return Err(e),
            Err(_) => return Err(unknown()),
        };
        if repo.host == ANY_HOST {
            // A URL always has a host, so this one leaves out its owner.
            if text.contains("://") {
                return Err(unknown());
            }
            return Ok(Self::bare(&repo.slug));
        }
        if repo.host_kind() == RepoHost::AzureRepos
            && AzureRepo::of_linked(&repo.host, &repo.slug).is_err()
        {
            return Err(unknown());
        }
        Ok(Self {
            host: Some(repo.host),
            slug: repo.slug,
        })
    }

    /// The repository a saved project names as `text`.
    pub(crate) fn saved(text: &str) -> Self {
        if crate::github::valid_repo_slug(text) {
            return Self::bare(text);
        }
        Self::given(text).unwrap_or_else(|_| Self::bare(text))
    }

    /// How a project saves it, which [`Named::saved`] reads back.
    fn text(&self) -> String {
        match &self.host {
            None => self.slug.clone(),
            Some(host) => AzureRepo::of_linked(host, &self.slug)
                .map_or_else(|_| format!("{host}/{}", self.slug), |repo| repo.web_url()),
        }
    }

    /// Whether it is repository `slug` on `host` (none: not known).
    pub(crate) fn is(&self, host: Option<&str>, slug: &str) -> bool {
        self.slug.eq_ignore_ascii_case(slug)
            && self
                .host
                .as_deref()
                .is_none_or(|own| host.is_some_and(|host| same_host(own, host)))
    }
}

/// Whether `a` and `b` are the same host: Azure Repos has several.
pub(crate) fn same_host(a: &str, b: &str) -> bool {
    let azure = |host| RepoHost::of_host(host) == RepoHost::AzureRepos;
    a.eq_ignore_ascii_case(b) || (azure(a) && azure(b))
}

/// The Azure Boards of `repo`'s project, as `tracker:` names them.
fn boards_of(repo: &AzureRepo) -> String {
    format!(
        "{}{}/{}",
        crate::tracker::BOARDS_PREFIX,
        repo.organization,
        repo.project
    )
}

/// The tracker `text` names, in the forms a plan's `tracker:` takes.
fn given_tracker(text: &str) -> Result<String> {
    let host = text.split_once('/').map_or("", |(host, _)| host);
    if RepoHost::of_remote(text) == RepoHost::AzureRepos
        || RepoHost::of_host(host) == RepoHost::AzureRepos
    {
        let boards = AzureRepo::parse_remote(text)
            .map(|repo| format!(": {}", boards_of(&repo)))
            .unwrap_or_default();
        bail!(
            "the tracker {text:?} is an Azure Repos repository, which has no issues: write \
             ado:<organization>/<project> for its project's Azure Boards{boards}"
        );
    }
    crate::plan::parse_tracker(text).map_err(|e| anyhow!("the tracker {e:#}"))
}

/// Repositories planned together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    /// Its repositories in the order their changes land: a pull request in one merges after
    /// the plan's pull requests in those before it. Each is `owner/repo` (on any host),
    /// `host/owner/repo` or an Azure Repos repository's web URL.
    pub repos: Vec<String>,
    /// What its plans' runs are tracked in: `owner/repo`, `host/owner/repo` or
    /// `ado:<organization>/<project>`. None when it was created without one (see
    /// [`Project::tracker_or_first`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracker: Option<String>,
    /// The repository given first, when the project has no tracker and another lands first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) first: Option<String>,
    /// Whether its merges and its sign-offs stay with its owner (#4620).
    #[serde(default, skip_serializing_if = "OwnerKeeps::is_unset")]
    pub keeps: OwnerKeeps,
}

/// The repository a step works in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRepo {
    /// None when the members of the step's squad share it from several hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// `owner/repo`, or `organization/project/repository` on Azure Repos.
    pub slug: String,
}

impl StepRepo {
    /// The one linked to `folder`, as `peer` shares it; none when that isn't known.
    pub(crate) fn of_folder(peer: &PeerInfo, folder: &str) -> Option<Self> {
        let share = peer.shares.iter().find(|share| share.name == folder)?;
        let (host, slug) = share.repo_parts()?;
        Some(Self {
            host: Some(host.to_owned()),
            slug: slug.to_owned(),
        })
    }

    /// Whether both are known to be the same repository, on the same host.
    pub(crate) fn same(&self, other: &Self) -> bool {
        let hosts = self.host.as_deref().zip(other.host.as_deref());
        self.slug.eq_ignore_ascii_case(&other.slug) && hosts.is_some_and(|(a, b)| same_host(a, b))
    }
}

impl Project {
    /// Project `name` of `repos` (each as `proofkin tracker link --repo` names it), whose
    /// changes land in `order` (the repositories that land first, in order; the others follow
    /// as `repos` gives them), tracked in `tracker`, if given.
    pub fn new(
        name: &str,
        repos: &[String],
        order: &[String],
        tracker: Option<&str>,
    ) -> Result<Self> {
        let name = name.trim();
        if !crate::profile::name_ok(name) {
            bail!("project names use letters, digits, '-', '_' or '.' (got {name:?})");
        }
        let mut given: Vec<Named> = Vec::new();
        for repo in repos.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            let named = Named::given(repo)?;
            for other in &given {
                if !other.slug.eq_ignore_ascii_case(&named.slug) {
                    continue;
                }
                match (&other.host, &named.host) {
                    (Some(a), Some(b)) if !same_host(a, b) => {}
                    (Some(_), Some(_)) | (None, None) => bail!("{repo} is given twice"),
                    _ => bail!(
                        "{} is given with and without a host, and without one it is on any \
                         host: name the host of each",
                        named.slug
                    ),
                }
            }
            given.push(named);
        }
        if given.is_empty() {
            bail!("a project links repositories: give at least one");
        }
        if given.len() > MAX_REPOS {
            bail!("a project links at most {MAX_REPOS} repositories");
        }
        let mut landing: Vec<&Named> = Vec::new();
        for repo in order.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            let known = Named::given(repo).ok().and_then(|named| {
                given.iter().find(|known| {
                    known.host.is_some() == named.host.is_some()
                        && known.is(named.host.as_deref(), &named.slug)
                })
            });
            let Some(known) = known else {
                bail!("the order names {repo}, which isn't one of the project's repositories");
            };
            if landing.contains(&known) {
                bail!("the order names {repo} twice");
            }
            landing.push(known);
        }
        let rest: Vec<&Named> = given.iter().filter(|r| !landing.contains(r)).collect();
        landing.extend(rest);
        let tracker = tracker
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(given_tracker)
            .transpose()?;
        let first = (tracker.is_none() && landing[0] != &given[0]).then(|| given[0].text());
        Ok(Self {
            name: name.to_owned(),
            repos: landing.into_iter().map(Named::text).collect(),
            tracker,
            first,
            keeps: OwnerKeeps::default(),
        })
    }

    /// It, still tracked as `first`, the repository it was given first before a change, while
    /// that is one of its repositories in any form, with or without its host, and it names no
    /// tracker.
    pub(crate) fn still_first(mut self, first: &str) -> Self {
        let was = Named::saved(first);
        let at = self.repos.iter().position(|repo| {
            let now = Named::saved(repo);
            now.is(was.host.as_deref(), &was.slug) || was.is(now.host.as_deref(), &now.slug)
        });
        if self.tracker.is_none()
            && let Some(at) = at
        {
            self.first = (at > 0).then(|| self.repos[at].clone());
        }
        self
    }

    /// The tracker it names, else the first repository it was given.
    pub fn tracker_or_first(&self) -> &str {
        self.tracker
            .as_deref()
            .or(self.first.as_deref())
            .or(self.repos.first().map(String::as_str))
            .unwrap_or_default()
    }

    /// Where its plans' runs are tracked: the tracker it names, else the first repository it was
    /// given, or its project's Azure Boards on Azure Repos. People and models are told
    /// [`crate::tracker::project_tracked_in`], which knows the tracker that repository is
    /// mapped to.
    pub fn tracked_in(&self) -> String {
        let named = self.tracker_or_first();
        if self.tracker.is_none()
            && let Some(host) = Named::saved(named).host
            && let Ok(repo) = AzureRepo::of_linked(&host, &Named::saved(named).slug)
        {
            return boards_of(&repo);
        }
        named.to_owned()
    }

    /// The repository whose tracker is the project's: the first it was given, with its host if
    /// it names one. None when the project names a tracker.
    pub(crate) fn tracked_as(&self) -> Option<StepRepo> {
        if self.tracker.is_some() {
            return None;
        }
        let Named { host, slug } = Named::saved(self.tracker_or_first());
        Some(StepRepo { host, slug })
    }

    /// What the owner is told of repository `slug`, which the project names without a host and
    /// which is known on each of `hosts`, from linked folders or the profile's records.
    pub(crate) fn asks_host(&self, slug: &str, hosts: &[String]) -> String {
        let forms: Vec<String> = hosts.iter().map(|host| format!("{host}/{slug}")).collect();
        let name = &self.name;
        format!(
            "project {name} names {slug} without its host, and {slug} is on {}: name the host in \
             the project, as {} (proofkin project create {name} with its repositories again \
             replaces it)",
            hosts.join(" and "),
            forms.join(" or ")
        )
    }

    /// Where `repo` comes in the order the project's changes land (0: first); none when it
    /// isn't one of its repositories.
    pub fn rank(&self, repo: &StepRepo) -> Option<usize> {
        self.repos
            .iter()
            .position(|r| Named::saved(r).is(repo.host.as_deref(), &repo.slug))
    }

    /// Whether `slug` on `host` is one of its repositories.
    pub(crate) fn links(&self, host: &str, slug: &str) -> bool {
        self.rank(&StepRepo {
            host: Some(host.to_owned()),
            slug: slug.to_owned(),
        })
        .is_some()
    }

    /// Its repositories that none of `linked` is.
    pub(crate) fn unlinked(&self, linked: &[crate::github::Repo]) -> Vec<Named> {
        self.repos
            .iter()
            .map(|text| Named::saved(text))
            .filter(|named| !linked.iter().any(|r| named.is(Some(&r.host), &r.slug)))
            .collect()
    }

    /// Each place `repo` may come in that order, earliest first: its [`Self::rank`], or, while
    /// its host isn't known, that of each of the project's repositories of its name.
    fn possible_ranks(&self, repo: &StepRepo) -> Vec<usize> {
        if let Some(rank) = self.rank(repo) {
            return vec![rank];
        }
        if repo.host.is_some() {
            return Vec::new();
        }
        let named = |text: &str| Named::saved(text).slug.eq_ignore_ascii_case(&repo.slug);
        (0..self.repos.len())
            .filter(|n| named(&self.repos[*n]))
            .collect()
    }

    /// `repo`, which isn't one of the project's, as a message names it: with its host when
    /// only that tells it from one of the project's.
    fn outside_name(&self, repo: &StepRepo) -> String {
        let slug = &repo.slug;
        let alike = |r: &String| Named::saved(r).slug.eq_ignore_ascii_case(slug);
        match &repo.host {
            _ if !self.repos.iter().any(alike) => slug.clone(),
            Some(host) => format!("{host}/{slug}"),
            None => format!("{slug} on several hosts"),
        }
    }
}

/// A profile's projects (`projects.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectStore {
    #[serde(default)]
    pub projects: Vec<Project>,
}

impl ProjectStore {
    /// The projects at `path`: none when there is no such file.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Changes the projects at `path` with `change` and saves them, holding their lock, so
    /// the web UI and the CLI never overwrite each other's changes. Nothing is saved when
    /// `change` fails.
    pub fn update<T>(path: &Path, change: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut store = Self::load(path)?;
        let out = change(&mut store)?;
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(&store)?)?;
        Ok(out)
    }

    pub fn get(&self, name: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.name == name)
    }

    /// Project `name`, or why there is none.
    pub fn find(&self, name: &str) -> Result<&Project> {
        self.get(name).with_context(|| {
            format!(
                "there is no project {name}: create it with proofkin project create or in \
                 Settings"
            )
        })
    }

    /// Project `name`, or one of no repositories when there is none: a plan that names it is
    /// held to no repository's plan conventions, rather than to every linked one's (#4421).
    /// The plan check says that there is no such project.
    pub(crate) fn named(&self, name: &str) -> Project {
        self.get(name).cloned().unwrap_or_else(|| Project {
            name: name.to_owned(),
            repos: Vec::new(),
            tracker: None,
            first: None,
            keeps: OwnerKeeps::default(),
        })
    }

    /// Adds `project`, or replaces the one of its name, and returns it as set: it keeps with
    /// its owner what the one it replaces does, with `change` made.
    pub fn replace(&mut self, mut project: Project, change: KeepsChange) -> Project {
        let was = self.get(&project.name).map(|p| p.keeps).unwrap_or_default();
        project.keeps = change.apply(was);
        self.set(project.clone());
        project
    }

    /// Adds `project`, or replaces the one of its name.
    pub fn set(&mut self, project: Project) {
        self.projects.retain(|p| p.name != project.name);
        self.projects.push(project);
        self.projects.sort_by(|a, b| a.name.cmp(&b.name));
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.projects.len();
        self.projects.retain(|p| p.name != name);
        self.projects.len() != before
    }
}

/// The project `plan` is in (`project:`), as `profile` has it; none when it names none.
pub fn of_plan(profile: &Profile, plan: &Plan) -> Result<Option<Project>> {
    let Some(name) = &plan.project else {
        return Ok(None);
    };
    ProjectStore::load(&profile.projects_path())?
        .find(name)
        .cloned()
        .map(Some)
}

/// The project whose repositories' plan conventions `plan` follows: the one it names, of no
/// repositories when `profile` doesn't have it (see [`ProjectStore::named`]) or its projects
/// can't be read; none when it names none, for every linked repository's.
pub fn named_by(profile: &Profile, plan: &Plan) -> Option<Project> {
    let name = plan.project.as_deref()?;
    let projects = ProjectStore::load(&profile.projects_path()).unwrap_or_default();
    Some(projects.named(name))
}

/// The repository step `step` works in: the one linked to its folder, as its peer shares it,
/// or as every connected member of its squad that shares it does. None when that isn't known.
pub fn step_repo(step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> Option<StepRepo> {
    let folder = step.share.as_deref()?;
    let linked = |peer: &PeerInfo| StepRepo::of_folder(peer, folder);
    match &step.target {
        Target::Peer(name) => peers.iter().find(|p| &p.name == name).and_then(linked),
        Target::Squad(name) => {
            let mut repos = squads.online(name, peers)?.into_iter().filter_map(linked);
            let mut first = repos.next()?;
            for repo in repos {
                if !repo.slug.eq_ignore_ascii_case(&first.slug) {
                    return None;
                }
                let same = first
                    .host
                    .as_deref()
                    .zip(repo.host.as_deref())
                    .is_some_and(|(a, b)| same_host(a, b));
                if !same {
                    first.host = None;
                }
            }
            Some(first)
        }
        Target::Workiq => None,
    }
}

/// The repository each of `plan`'s steps works in, by step, where it is known (see
/// [`step_repo`]).
pub fn plan_repos(
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> BTreeMap<String, StepRepo> {
    plan.steps
        .iter()
        .filter_map(|step| Some((step.id.clone(), step_repo(step, peers, squads)?)))
        .collect()
}

/// Every repository `plan`'s steps work in, for a setting that any of them may have (see
/// [`crate::owner_keeps::Settings::read`]). A step finished in `done` worked in the one its
/// record says its folder was linked to then ([`crate::evidence::Evidence::repo`]), and any
/// other in those that [`step_repos`] tells. None for one that isn't known: a finished step's
/// record doesn't say, or as `step_repos` says.
pub(crate) fn work_repos(
    plan: &Plan,
    done: &[(String, StepState)],
    peers: &[PeerInfo],
    squads: Option<&SquadStore>,
    allowed: Option<&[String]>,
) -> Vec<Option<StepRepo>> {
    let of = |step: &Step| {
        let state = done.iter().find(|(id, _)| *id == step.id);
        if let Some((_, StepState::Done { evidence, .. })) = state
            && step.share.is_some()
            && step.target != Target::Workiq
        {
            return match evidence.as_ref().and_then(|record| record.repo.as_deref()) {
                Some("") => Vec::new(),
                Some(repo) => vec![linked_repo(crate::shares::repo_parts(repo))],
                None => vec![None],
            };
        }
        step_repos(step, peers, squads, allowed)
    };
    plan.steps.iter().flat_map(of).collect()
}

/// The repositories `step` may work in: those that the connected peers that share its folder
/// have linked to it, those of the squad it falls back to (`or #squad`) included, and maybe
/// another while a member of either squad isn't connected. None for one that isn't known now:
/// no connected peer shares the folder, or the peer can't tell; a step without a folder, or in
/// one linked to no repository, has none. `squads` and `allowed`, the allowlist's names, which
/// are `#any`'s members, are none when they can't be read.
pub(crate) fn step_repos(
    step: &Step,
    peers: &[PeerInfo],
    squads: Option<&SquadStore>,
    allowed: Option<&[String]>,
) -> Vec<Option<StepRepo>> {
    let Some(folder) = step.share.as_deref() else {
        return Vec::new();
    };
    let connected = |name: &String| peers.iter().any(|info| info.name == *name);
    let fallback = (step.fallback.as_ref()).map(|to| Target::Squad(to.squad.clone()));
    let mut repos = Vec::new();
    for target in std::iter::once(&step.target).chain(&fallback) {
        let all_connected = match target {
            Target::Peer(_) | Target::Workiq => true,
            Target::Squad(name) if squads.is_some_and(|squads| squads.is_any(name)) => {
                allowed.is_some_and(|names| names.iter().all(connected))
            }
            Target::Squad(name) => squads
                .and_then(|squads| squads.get(name))
                .is_some_and(|squad| squad.members.iter().all(connected)),
        };
        let mut found = target_repos(target, folder, peers, squads);
        if !all_connected {
            found.push(None);
        }
        for repo in found {
            if !repos.contains(&repo) {
                repos.push(repo);
            }
        }
    }
    repos
}

/// The repositories that `target`'s connected members have linked to `folder` (see
/// [`step_repos`]).
fn target_repos(
    target: &Target,
    folder: &str,
    peers: &[PeerInfo],
    squads: Option<&SquadStore>,
) -> Vec<Option<StepRepo>> {
    let members: Vec<&PeerInfo> = match target {
        Target::Peer(name) => peers.iter().filter(|p| &p.name == name).collect(),
        Target::Squad(name) => squads
            .and_then(|squads| squads.online(name, peers))
            .unwrap_or_default(),
        Target::Workiq => return Vec::new(),
    };
    let shared: Vec<_> = members
        .into_iter()
        .filter_map(|peer| peer.shares.iter().find(|share| share.name == folder))
        .collect();
    if shared.is_empty() {
        return vec![None];
    }
    share_repos(shared)
}

/// The repository each of `shares` is linked to, or none for one that can't be told, as when its
/// agent doesn't say that it read its links; one linked to no repository is left out.
fn share_repos<'a>(shares: impl IntoIterator<Item = &'a ShareInfo>) -> Vec<Option<StepRepo>> {
    shares
        .into_iter()
        .filter(|share| share.repo.is_some() || !share.links_read)
        .map(|share| linked_repo(share.repo_parts()))
        .collect()
}

/// The repository of a link's host and slug.
fn linked_repo(parts: Option<(&str, &str)>) -> Option<StepRepo> {
    parts.map(|(host, slug)| StepRepo {
        host: Some(host.to_owned()),
        slug: slug.to_owned(),
    })
}

/// Each folder connected `peers` share that is linked to `repo`, as steps name it
/// (`@peer:folder`), with the host its repository is on.
fn linked_to<'a>(repo: &Named, peers: &'a [PeerInfo]) -> Vec<(String, &'a str)> {
    peers
        .iter()
        .filter(|peer| crate::profile::name_ok(&peer.name))
        .flat_map(|peer| peer.shares.iter().map(move |share| (peer, share)))
        .filter(|(_, share)| crate::profile::name_ok(&share.name))
        .filter_map(|(peer, share)| {
            let (host, slug) = share.repo_parts()?;
            repo.is(Some(host), slug)
                .then(|| (format!("@{}:{}", peer.name, share.name), host))
        })
        .collect()
}

/// The folders connected `peers` share that are linked to `repo`, one of a project's
/// repositories, as steps name them (`@peer:folder`).
pub fn folders_of(repo: &str, peers: &[PeerInfo]) -> Vec<String> {
    linked_to(&Named::saved(repo), peers)
        .into_iter()
        .map(|(folder, _)| folder)
        .collect()
}

/// The slug of `repo`, one of a project's repositories (`owner/repo`, or
/// `organization/project/repository` on Azure Repos), and the hosts it is on, in order: the
/// one it names, else each that folders of connected `peers` linked to it report.
pub fn slug_and_hosts(repo: &str, peers: &[PeerInfo]) -> (String, Vec<String>) {
    let named = Named::saved(repo);
    let hosts = match &named.host {
        Some(host) => vec![host.clone()],
        None => linked_hosts(&named, peers),
    };
    (named.slug, hosts)
}

/// The hosts that folders of connected `peers` linked to `repo` report, in order, once each.
fn linked_hosts(repo: &Named, peers: &[PeerInfo]) -> Vec<String> {
    let hosts: BTreeSet<String> = linked_to(repo, peers)
        .into_iter()
        .map(|(_, host)| host.to_ascii_lowercase())
        .collect();
    hosts.into_iter().collect()
}

/// The repositories `project` names without a host that folders of connected `peers` are
/// linked to on more than one, each with those hosts in order.
pub fn on_several_hosts(project: &Project, peers: &[PeerInfo]) -> Vec<(String, Vec<String>)> {
    project
        .repos
        .iter()
        .filter_map(|repo| {
            let named = Named::saved(repo);
            if named.host.is_some() {
                return None;
            }
            let hosts = linked_hosts(&named, peers);
            (hosts.len() > 1).then(|| (repo.clone(), hosts))
        })
        .collect()
}

/// The hosts, in order, that folders of connected `peers` linked to repository `slug` report it
/// on.
pub(crate) fn hosts_of(slug: &str, peers: &[PeerInfo]) -> Vec<String> {
    linked_hosts(&Named::bare(slug), peers)
}

/// What a model that plans work in `project` is told of it: its repositories in the order
/// their changes land, with the folders of connected `peers` linked to each, and what its runs
/// are `tracked_in` (see [`crate::tracker::project_tracked_in`]).
pub fn prompt_text(project: &Project, peers: &[PeerInfo], tracked_in: &str) -> String {
    let mut text = format!(
        "Project {} links these repositories, in the order their changes land:\n",
        project.name
    );
    for (n, repo) in project.repos.iter().enumerate() {
        let folders = folders_of(repo, peers);
        let where_ = if folders.is_empty() {
            "no folder you may use is linked to it".to_owned()
        } else {
            folders.join(", ")
        };
        text += &format!("{}. {repo}: {where_}\n", n + 1);
    }
    text += &format!("Its runs are tracked in {tracked_in}.");
    text
}

/// The plan's pull request steps by repository, in `project`'s landing order (each
/// repository's in plan order); repositories without one are left out. `repos` are the
/// steps' repositories ([`plan_repos`]).
pub fn pull_order(
    project: &Project,
    plan: &Plan,
    repos: &BTreeMap<String, StepRepo>,
) -> Vec<(String, Vec<String>)> {
    project
        .repos
        .iter()
        .enumerate()
        .filter_map(|(n, repo)| {
            let steps: Vec<String> = plan
                .steps
                .iter()
                .filter(|step| {
                    step.pr && repos.get(&step.id).and_then(|r| project.rank(r)) == Some(n)
                })
                .map(|step| step.id.clone())
                .collect();
            (!steps.is_empty()).then(|| (repo.clone(), steps))
        })
        .collect()
}

/// The first pull request step of `plan` that waits (through `after`) for one in a
/// repository that lands after its own in `project`, with that one: the plan orders them
/// against the project, so its own order wins and the project's isn't kept.
pub fn inversion(
    project: &Project,
    plan: &Plan,
    repos: &BTreeMap<String, StepRepo>,
) -> Option<(String, String)> {
    let rank = |id: &str| repos.get(id).and_then(|repo| project.rank(repo));
    plan.steps.iter().filter(|s| s.pr).find_map(|step| {
        let own = rank(&step.id)?;
        let before = crate::plan::ancestors(plan, &step.id);
        plan.steps
            .iter()
            .find(|other| {
                other.pr && before.contains(&other.id) && rank(&other.id).is_some_and(|r| r > own)
            })
            .map(|later| (step.id.clone(), later.id.clone()))
    })
}

/// Why a pull request doesn't merge yet: one of the plan's in a repository that lands before
/// its own hasn't merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    /// The pull request step it waits for, and that step's repository.
    pub step: String,
    pub repo: String,
    /// The repository of the pull request held.
    pub lands: String,
    pub project: String,
    /// That pull request ended without merging: the merge of this one is left to its owner.
    pub stopped: bool,
}

impl Hold {
    /// What the held pull request's card says.
    pub fn words(&self) -> String {
        let Self {
            step,
            repo,
            lands,
            project,
            stopped,
        } = self;
        if *stopped {
            format!(
                "the pull request of step {step} in {repo} ended without merging, and {repo} \
                 lands before {lands} in project {project}"
            )
        } else {
            format!(
                "waits for the pull request of step {step} in {repo} to merge first: {repo} \
                 lands before {lands} in project {project}"
            )
        }
    }
}

/// Why pull request step `step` of `plan` doesn't merge yet in `project`'s order: the
/// plan's pull requests in repositories that land before its own merge first, the one that
/// ended without merging first of all, then the earliest. None when they have merged, or
/// when the plan orders them itself (`after`, or an [`inversion`]). One whose repository's host
/// isn't known yet counts as in the earliest it may be in, though never before one it waits
/// for itself, so that no two wait for each other. `repos` are the steps' repositories
/// ([`plan_repos`]) and `states` their states.
pub fn hold(
    project: &Project,
    plan: &Plan,
    step: &str,
    repos: &BTreeMap<String, StepRepo>,
    states: &BTreeMap<String, StepState>,
) -> Option<Hold> {
    let own = project.rank(repos.get(step)?)?;
    if inversion(project, plan, repos).is_some() {
        return None;
    }
    let before = crate::plan::ancestors(plan, step);
    plan.steps
        .iter()
        .enumerate()
        .filter(|(_, other)| other.pr && other.id != step && !before.contains(&other.id))
        .filter_map(|(index, other)| {
            let repo = repos.get(&other.id)?;
            let rank = match project.rank(repo) {
                Some(rank) => rank,
                None => {
                    let waits_for = crate::plan::ancestors(plan, &other.id);
                    let after = plan
                        .steps
                        .iter()
                        .filter(|s| s.pr && waits_for.contains(&s.id))
                        .filter_map(|s| project.rank(repos.get(&s.id)?))
                        .max();
                    project
                        .possible_ranks(repo)
                        .into_iter()
                        .find(|rank| after.is_none_or(|after| *rank >= after))?
                }
            };
            if rank >= own {
                return None;
            }
            let stopped = match states.get(&other.id) {
                Some(StepState::Done { .. }) => return None,
                Some(
                    StepState::Failed { .. }
                    | StepState::Skipped { .. }
                    | StepState::Cancelled { .. },
                ) => true,
                _ => false,
            };
            let hold = Hold {
                step: other.id.clone(),
                repo: project.repos[rank].clone(),
                lands: project.repos[own].clone(),
                project: project.name.clone(),
                stopped,
            };
            Some(((!stopped, rank, index), hold))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, hold)| hold)
}

/// What the plan check says of `plan` in `project`, with `peers` connected and `squads`:
/// warnings for a repository the project names without a host while linked folders are in it on
/// several, for a step whose folder is linked to a repository outside the project, a pull
/// request step whose repository isn't known (it doesn't merge in the project's order), and
/// a plan that orders its pull requests against the project's order.
pub fn warnings(
    project: &Project,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<Problem> {
    let repos = plan_repos(plan, peers, squads);
    let about = |step: Option<&str>, message: String| Problem {
        step: step.map(str::to_owned),
        claim: None,
        code: None,
        error: false,
        info: false,
        details: Vec::new(),
        message,
        fixes: Vec::new(),
    };
    let warning = |step: &str, message: String| about(Some(step), message);
    let name = &project.name;
    let mut problems: Vec<Problem> = on_several_hosts(project, peers)
        .iter()
        .map(|(repo, hosts)| about(None, project.asks_host(repo, hosts)))
        .collect();
    for step in &plan.steps {
        match repos.get(&step.id) {
            Some(repo) if project.rank(repo).is_none() => problems.push(warning(
                &step.id,
                format!(
                    "its folder is linked to {}, which isn't one of project {name}'s \
                     repositories ({})",
                    project.outside_name(repo),
                    project.repos.join(", ")
                ),
            )),
            None if step.pr => problems.push(warning(
                &step.id,
                format!(
                    "the repository linked to its folder isn't known (is its peer \
                     connected?), so its pull request doesn't merge in project {name}'s order"
                ),
            )),
            _ => {}
        }
    }
    if let Some((step, later)) = inversion(project, plan, &repos) {
        let named = |id: &str| {
            let rank = project.rank(&repos[id]);
            rank.map_or("", |rank| project.repos[rank].as_str())
        };
        problems.push(warning(
            &step,
            format!(
                "it waits for step {later}'s pull request in {}, which lands after {} in \
                 project {name}: the plan's order wins, so its pull requests don't merge in \
                 the project's order",
                named(&later),
                named(&step)
            ),
        ));
    }
    problems
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::llm::{Access, Provider};
    use crate::owner_keeps::{DelegateKept, MergeKept};
    use crate::plan::merge_queue::{self, Entry};

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// Project shop: its web app, its API and its infrastructure, which lands first, then
    /// the API, then the web app.
    fn shop() -> Project {
        Project::new(
            "shop",
            &strings(&["acme/web", "acme/api", "acme/infra"]),
            &strings(&["acme/infra", "acme/api"]),
            None,
        )
        .unwrap()
    }

    /// Saves project shop of `repos`, tracked in `tracker`, in `profile`.
    pub(crate) fn save_shop(profile: &Profile, repos: &[&str], tracker: Option<&str>) {
        let shop = project(repos, tracker).unwrap();
        ProjectStore::update(&profile.projects_path(), |store| {
            store.set(shop);
            Ok(())
        })
        .unwrap();
    }

    /// A connected peer sharing `folders` (name, linked repository) for pull requests.
    pub(crate) fn peer(name: &str, folders: &[(&str, &str)]) -> PeerInfo {
        PeerInfo {
            name: name.into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: folders
                .iter()
                .map(|(folder, repo)| ShareInfo {
                    name: (*folder).into(),
                    access: Access::WorkspaceWrite,
                    repo: Some((*repo).into()),
                    pull_requests: true,
                    ..Default::default()
                })
                .collect(),
            owner: None,
            role: None,
            agent: None,
            load: None,
            paused: false,
            can_control: false,
            control_scope: Default::default(),
            availability: Default::default(),
            machine: None,
            models: Default::default(),
            offers: Default::default(),
            refusals: Vec::new(),
        }
    }

    fn running() -> StepState {
        StepState::Running {
            peer: "dev".into(),
            progress: None,
        }
    }

    fn done() -> StepState {
        StepState::Done {
            peer: "dev".into(),
            output: "done".into(),
            evidence: None,
            verified: true,
            patch: None,
            model: None,
            note: None,
            pull: None,
            built_on: None,
            repo: None,
            handed_on_by: Vec::new(),
        }
    }

    #[test]
    fn a_plans_work_is_in_every_repository_its_folders_are_linked_to_and_unknown_when_offline() {
        let mut dev = peer("dev", &[("web", "acme/web"), ("notes", "")]);
        dev.shares[1].repo = None;
        dev.shares[1].links_read = true;
        let mut old = dev.shares[1].clone();
        (old.name, old.links_read) = ("old".into(), false);
        dev.shares.push(old);
        let peers = [dev, peer("ops", &[("web", "ghe.example/acme/web")])];
        let mut squads = SquadStore::default();
        squads
            .set("team", strings(&["dev", "ops", "away"]))
            .unwrap();
        let on = |host: &str| {
            Some(StepRepo {
                host: Some(host.into()),
                slug: "acme/web".into(),
            })
        };
        squads.set("both", strings(&["dev", "ops"])).unwrap();
        let plan =
            |step: &str| Plan::parse(&format!("{step}\nok after work approve @me Fine?")).unwrap();
        let allowed = strings(&["dev", "ops"]);
        let work = |step: &str, squads: Option<&SquadStore>| {
            work_repos(&plan(step), &[], &peers, squads, Some(&allowed))
        };
        for (step, repos) in [
            ("work @dev:web Add it", vec![on("github.com")]),
            // Each connected member's, though they differ.
            (
                "work #both:web Add it",
                vec![on("github.com"), on("ghe.example")],
            ),
            (
                "work #any:web Add it",
                vec![on("github.com"), on("ghe.example")],
            ),
            // And maybe that of the member that isn't connected.
            (
                "work #team:web Add it",
                vec![on("github.com"), on("ghe.example"), None],
            ),
            ("work #team:notes Add it", vec![None]),
            // Those it may move to, too.
            (
                "work @dev:web or #both Add it",
                vec![on("github.com"), on("ghe.example")],
            ),
            (
                "work @dev:web or #team Add it",
                vec![on("github.com"), on("ghe.example"), None],
            ),
            // Linked to no repository, which is known.
            ("work @dev:notes Add it", vec![]),
            ("work @dev Add it", vec![]),
            // An older agent doesn't say whether it could read its links.
            ("work @dev:old Add it", vec![None]),
            // Only a peer that isn't connected could tell.
            ("work @away:web Add it", vec![None]),
            ("work #team:api Add it", vec![None]),
        ] {
            assert_eq!(work(step, Some(&squads)), repos, "{step}");
        }
        assert_eq!(work("work #team:web Add it", None), [None]);
        let any = plan("work #any:web Add it");
        for allowed in [None, Some(&strings(&["dev", "ops", "away"])[..])] {
            let repos = work_repos(&any, &[], &peers, Some(&squads), allowed);
            assert_eq!(repos, [on("github.com"), on("ghe.example"), None]);
        }
    }

    /// Finished work stays in the repository its folder was linked to then, wherever its
    /// peer's folder is linked now and wherever the rest of its squad works.
    #[test]
    fn finished_work_is_in_the_repository_its_record_names() {
        use crate::evidence::{Evidence, EvidenceKind};

        let key = iroh::SecretKey::from_bytes(&[7; 32]);
        // Its folder was relinked since the work was done.
        let mut dev = peer("dev", &[("web", "acme/other")]);
        dev.id = key.public();
        let peers = [dev, peer("ops", &[("web", "acme/ops")])];
        let mut squads = SquadStore::default();
        squads.set("team", strings(&["dev", "ops"])).unwrap();
        let plan = Plan::parse("work #team:web Add it\nok after work approve @me Fine?").unwrap();
        let work = |repo: Option<&str>, peers: &[PeerInfo]| {
            let mut signed =
                Evidence::new(EvidenceKind::Task, "dev", key.public(), key.public(), 7);
            signed.share = Some("web".into());
            signed.repo = repo.map(str::to_owned);
            let mut state = done();
            if let StepState::Done { evidence, .. } = &mut state {
                *evidence = Some(signed.sign("done", &key));
            }
            let finished = [("work".to_owned(), state)];
            work_repos(&plan, &finished, peers, Some(&squads), None)
        };
        let on = |host: &str| {
            Some(StepRepo {
                host: Some(host.into()),
                slug: "acme/web".into(),
            })
        };
        for peers in [&peers[..], &[]] {
            assert_eq!(work(Some("acme/web"), peers), [on("github.com")]);
            assert_eq!(
                work(Some("ghe.example/acme/web"), peers),
                [on("ghe.example")]
            );
            assert_eq!(work(Some(""), peers), [], "linked to no repository then");
            assert_eq!(work(None, peers), [None], "an older record doesn't say");
        }
        let unsigned = [("work".to_owned(), done())];
        assert_eq!(
            work_repos(&plan, &unsigned, &peers, Some(&squads), None),
            [None]
        );
    }

    #[test]
    fn a_project_of_three_repositories_keeps_its_landing_order_and_tracker() {
        let shop = shop();
        assert_eq!(shop.repos, ["acme/infra", "acme/api", "acme/web"]);
        // Without a tracker, the first repository given tracks its runs.
        assert_eq!(shop.tracker, None);
        assert_eq!(shop.tracker_or_first(), "acme/web");
        let on_github = |slug: &str| StepRepo {
            host: Some("github.com".into()),
            slug: slug.into(),
        };
        assert_eq!(shop.rank(&on_github("ACME/API")), Some(1));
        assert_eq!(shop.rank(&on_github("acme/other")), None);
        let tracked = Project::new(
            " shop ",
            &strings(&["acme/web", "acme/api", " acme/infra "]),
            &[],
            Some("acme/planning"),
        )
        .unwrap();
        assert_eq!(tracked.name, "shop");
        assert_eq!(tracked.repos, ["acme/web", "acme/api", "acme/infra"]);
        assert_eq!(tracked.tracker.as_deref(), Some("acme/planning"));

        let refused = |name: &str, repos: &[&str], order: &[&str], tracker: Option<&str>| {
            let error = Project::new(name, &strings(repos), &strings(order), tracker).unwrap_err();
            format!("{error:#}")
        };
        let three = ["acme/web", "acme/api", "acme/infra"];
        assert_eq!(
            refused("shop", &[" "], &[], None),
            "a project links repositories: give at least one"
        );
        assert_eq!(
            refused("shop", &["acme/web", "Acme/Web"], &[], None),
            "Acme/Web is given twice"
        );
        assert!(refused("shop", &["acme/web", "https://x/y"], &[], None).contains("owner/repo"));
        assert!(refused("../shop", &three, &[], None).starts_with("project names use"));
        assert_eq!(
            refused("shop", &three, &["acme/other"], None),
            "the order names acme/other, which isn't one of the project's repositories"
        );
        assert_eq!(
            refused("shop", &three, &["acme/api", "ACME/API"], None),
            "the order names ACME/API twice"
        );
        assert!(refused("shop", &three, &[], Some("not a repo")).starts_with("the tracker"));
        let many: Vec<String> = (0..=MAX_REPOS).map(|n| format!("acme/r{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(refused("shop", &many, &[], None).contains("at most 20"));

        // Saved under their lock, by name; a change that fails saves nothing.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        assert_eq!(ProjectStore::load(&path).unwrap(), ProjectStore::default());
        ProjectStore::update(&path, |store| {
            store.set(shop.clone());
            store.set(Project {
                name: "docs".into(),
                ..tracked
            });
            Ok(())
        })
        .unwrap();
        let failed: Result<()> = ProjectStore::update(&path, |store| {
            store.remove("shop");
            bail!("no")
        });
        assert!(failed.is_err());
        let store = ProjectStore::load(&path).unwrap();
        let names: Vec<&str> = store.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["docs", "shop"]);
        assert_eq!(store.find("shop").unwrap(), &shop);
        assert_eq!(
            format!("{:#}", store.find("blog").unwrap_err()),
            "there is no project blog: create it with proofkin project create or in Settings"
        );
        assert!(ProjectStore::update(&path, |store| Ok(store.remove("docs"))).unwrap());
        assert!(!ProjectStore::update(&path, |store| Ok(store.remove("docs"))).unwrap());
        assert_eq!(
            ProjectStore::load(&path).unwrap().projects,
            std::slice::from_ref(&shop)
        );

        // The model planning in it learns each repository's folders, in the landing order.
        let peers = vec![
            peer("ops", &[("infra", "acme/infra")]),
            peer(
                "dev",
                &[("api", "acme/api"), ("web", "github.com/acme/web")],
            ),
        ];
        assert_eq!(
            prompt_text(&shop, &peers, &shop.tracked_in()),
            "Project shop links these repositories, in the order their changes land:\n\
             1. acme/infra: @ops:infra\n\
             2. acme/api: @dev:api\n\
             3. acme/web: @dev:web\n\
             Its runs are tracked in acme/web."
        );
        let alone = [peer("ops", &[("infra", "acme/infra")])];
        let asked = prompt_text(&shop, &alone, &shop.tracked_in());
        assert!(asked.contains("3. acme/web: no folder you may use"));
    }

    const PLAN: &str = "project: shop
infra @ops:infra Add the queue the API sends orders to
api-a @dev:api Add the orders endpoint
api-b @dev:api Add the stock endpoint
web @dev:web Show orders and stock
infra-pr after infra pr @ops:infra
api-a-pr after api-a pr @dev:api
api-b-pr after api-b pr @dev:api
web-pr after web pr @dev:web
";

    #[test]
    fn the_merge_queue_keeps_each_repositorys_order() {
        let shop = shop();
        let plan = Plan::parse(PLAN).unwrap();
        assert_eq!(plan.project.as_deref(), Some("shop"));
        let peers = vec![
            peer("ops", &[("infra", "acme/infra")]),
            peer("dev", &[("api", "acme/api"), ("web", "acme/web")]),
        ];
        let squads = SquadStore::default();
        let repos = plan_repos(&plan, &peers, &squads);
        assert_eq!(repos["infra-pr"].slug, "acme/infra");
        assert_eq!(repos["api-b"].slug, "acme/api");
        assert_eq!(repos["web-pr"].slug, "acme/web");
        assert_eq!(
            pull_order(&shop, &plan, &repos),
            [
                ("acme/infra".to_owned(), strings(&["infra-pr"])),
                ("acme/api".to_owned(), strings(&["api-a-pr", "api-b-pr"])),
                ("acme/web".to_owned(), strings(&["web-pr"])),
            ]
        );
        assert!(warnings(&shop, &plan, &peers, &squads).is_empty());

        // The work is done and every pull request is open; they become ready in this order,
        // and each joins its repository's merge queue unless the project's order holds it.
        let mut states: BTreeMap<String, StepState> = plan
            .steps
            .iter()
            .map(|step| (step.id.clone(), if step.pr { running() } else { done() }))
            .collect();
        let ready = ["web-pr", "api-b-pr", "infra-pr", "api-a-pr"];
        let number = |step: &str| match step {
            "infra-pr" => 1,
            "api-a-pr" => 2,
            "api-b-pr" => 3,
            _ => 4,
        };
        let dir = tempfile::tempdir().unwrap();
        let queue = dir.path().join("merge-queue.json");
        let join = |states: &BTreeMap<String, StepState>| {
            let mut entries = merge_queue::read(&queue);
            for step in ready {
                if !matches!(states[step], StepState::Running { .. })
                    || hold(&shop, &plan, step, &repos, states).is_some()
                {
                    continue;
                }
                let (repo, n) = (&repos[step].slug, number(step));
                let url = format!("https://github.com/{repo}/pull/{n}");
                let entry = Entry::new("github.com", repo, n, &url, "run-1", step);
                entries = merge_queue::join(&queue, entry).unwrap();
            }
            entries
        };
        let queued = |entries: &[Entry]| -> Vec<String> {
            entries.iter().map(|entry| entry.step.clone()).collect()
        };
        let merge = |states: &mut BTreeMap<String, StepState>, step: &str| {
            states.insert(step.to_owned(), done());
            merge_queue::leave(&queue, "run-1", &[step]).unwrap();
        };

        // Only the infrastructure's pull request merges first.
        let entries = join(&states);
        assert_eq!(queued(&entries), ["infra-pr"]);
        assert!(merge_queue::is_first(&entries, "run-1", "infra-pr"));
        let held = hold(&shop, &plan, "web-pr", &repos, &states).unwrap();
        assert_eq!(
            held.words(),
            "waits for the pull request of step infra-pr in acme/infra to merge first: \
             acme/infra lands before acme/web in project shop"
        );
        assert_eq!(
            hold(&shop, &plan, "api-a-pr", &repos, &states).map(|h| h.step),
            Some("infra-pr".to_owned())
        );
        assert_eq!(hold(&shop, &plan, "infra-pr", &repos, &states), None);

        // Then the API's, in the order they became ready; the web app's waits for both.
        merge(&mut states, "infra-pr");
        let entries = join(&states);
        assert_eq!(queued(&entries), ["api-b-pr", "api-a-pr"]);
        assert!(merge_queue::is_first(&entries, "run-1", "api-b-pr"));
        assert_eq!(
            merge_queue::place(&entries, "run-1", "api-a-pr").as_deref(),
            Some("2nd in the merge queue for acme/api, after #3")
        );
        let held = hold(&shop, &plan, "web-pr", &repos, &states).unwrap();
        assert_eq!(
            (held.step.as_str(), held.repo.as_str()),
            ("api-a-pr", "acme/api")
        );
        merge(&mut states, "api-b-pr");
        let entries = join(&states);
        assert_eq!(queued(&entries), ["api-a-pr"]);
        assert!(hold(&shop, &plan, "web-pr", &repos, &states).is_some());

        // Then the web app's.
        merge(&mut states, "api-a-pr");
        let entries = join(&states);
        assert_eq!(queued(&entries), ["web-pr"]);
        assert!(merge_queue::is_first(&entries, "run-1", "web-pr"));

        // A pull request that ended without merging leaves those after it to their owner.
        states.insert("api-a-pr".into(), StepState::failed(None, "closed".into()));
        let stopped = hold(&shop, &plan, "web-pr", &repos, &states).unwrap();
        assert!(stopped.stopped);
        assert_eq!(
            stopped.words(),
            "the pull request of step api-a-pr in acme/api ended without merging, and \
             acme/api lands before acme/web in project shop"
        );

        // A plan that makes a pull request wait for one that lands after it keeps its own
        // order, and its check says so.
        let inverted = PLAN.replace("infra-pr after infra pr", "infra-pr after infra,web-pr pr");
        let inverted = Plan::parse(&inverted).unwrap();
        let repos = plan_repos(&inverted, &peers, &squads);
        let states: BTreeMap<String, StepState> = inverted
            .steps
            .iter()
            .map(|step| (step.id.clone(), if step.pr { running() } else { done() }))
            .collect();
        assert_eq!(hold(&shop, &inverted, "web-pr", &repos, &states), None);
        let warned = warnings(&shop, &inverted, &peers, &squads);
        assert_eq!(warned.len(), 1);
        assert_eq!(warned[0].step.as_deref(), Some("infra-pr"));
        assert!(warned[0].message.contains("the plan's order wins"));
        assert!(!warned[0].error);

        // A step in a repository outside the project, and a pull request whose repository
        // isn't known, are warned about.
        let outside = [
            peer("ops", &[("infra", "acme/other")]),
            peer("dev", &[("api", "acme/api")]),
        ];
        let warned = warnings(&shop, &plan, &outside, &squads);
        let about: Vec<(&str, &str)> = warned
            .iter()
            .map(|p| (p.step.as_deref().unwrap_or(""), p.message.as_str()))
            .collect();
        assert!(about.iter().any(|(step, message)| *step == "infra"
            && message.starts_with("its folder is linked to acme/other")));
        assert!(about.iter().any(|(step, message)| *step == "web-pr"
            && message.starts_with("the repository linked to its folder isn't known")));
    }

    const AZURE_API: &str = "https://dev.azure.com/acme/Shop%20App/_git/api";

    fn project(repos: &[&str], tracker: Option<&str>) -> Result<Project> {
        Project::new("shop", &strings(repos), &[], tracker)
    }

    /// Why a project of `repos` tracked in `tracker` is refused.
    fn refusal(repos: &[&str], tracker: Option<&str>) -> String {
        format!("{:#}", project(repos, tracker).unwrap_err())
    }

    #[test]
    fn a_changed_project_stays_tracked_as_its_first_repository_in_any_form() {
        let first = |repos: &[&str], tracker: Option<&str>, was: &str| {
            project(repos, tracker).unwrap().still_first(was).first
        };
        let hosted = "acme.ghe.com/acme/web";
        for (now, was, kept) in [
            (
                "git@ssh.dev.azure.com:v3/acme/Shop%20App/api",
                AZURE_API,
                AZURE_API,
            ),
            (
                "https://acme.visualstudio.com/Shop%20App/_git/api",
                AZURE_API,
                AZURE_API,
            ),
            ("https://acme.ghe.com/acme/web.git", hosted, hosted),
            (hosted, "acme/web", hosted),
            ("Acme/Web", hosted, "Acme/Web"),
        ] {
            let first = first(&["acme/infra", now], None, was);
            assert_eq!(first.as_deref(), Some(kept), "{now}");
        }
        // Landing first, gone or on another host, or with a tracker named, none is kept.
        assert_eq!(first(&["acme/web", "acme/api"], None, "acme/web"), None);
        assert_eq!(first(&["acme/infra", "acme/api"], None, "acme/web"), None);
        let other = "github.com/acme/web";
        assert_eq!(first(&["acme/infra", other], None, hosted), None);
        let tracked = first(&["acme/infra", "acme/web"], Some("acme/tasks"), "acme/web");
        assert_eq!(tracked, None);
    }

    #[test]
    fn an_azure_repos_repository_matches_its_folder_and_merges_in_the_projects_order() {
        // Any form of its URL names it, and what is saved reads back as the same repository.
        let ssh = "git@ssh.dev.azure.com:v3/acme/Shop%20App/api";
        let shop = project(&[ssh, "acme/web"], None).unwrap();
        assert_eq!(shop.repos, [AZURE_API, "acme/web"]);
        assert_eq!(project(&[AZURE_API, "acme/web"], None).unwrap(), shop);
        assert_eq!(
            refusal(&[AZURE_API, ssh], None),
            format!("{ssh} is given twice")
        );

        let peers = [
            peer(
                "dev",
                &[
                    ("api", "dev.azure.com/Acme/shop app/API"),
                    ("web", "acme/web"),
                ],
            ),
            peer("ops", &[("api", "dev.azure.com/acme/Other/api")]),
        ];
        assert_eq!(folders_of(&shop.repos[0], &peers), ["@dev:api"]);
        // Its first repository has no issues: its project's Azure Boards track the runs.
        assert_eq!(shop.tracked_in(), "ado:acme/Shop App");
        assert!(
            prompt_text(&shop, &peers, &shop.tracked_in())
                .ends_with("Its runs are tracked in ado:acme/Shop App.")
        );

        let plan = "project: shop
web @dev:web Show orders
api @dev:api Add the orders endpoint
web-pr after web pr @dev:web
api-pr after api pr @dev:api
";
        let plan = Plan::parse(plan).unwrap();
        let squads = SquadStore::default();
        assert!(warnings(&shop, &plan, &peers, &squads).is_empty());
        let repos = plan_repos(&plan, &peers, &squads);
        assert_eq!(
            pull_order(&shop, &plan, &repos),
            [
                (AZURE_API.to_owned(), strings(&["api-pr"])),
                ("acme/web".to_owned(), strings(&["web-pr"])),
            ]
        );
        let mut states = BTreeMap::from([("api-pr".to_owned(), running())]);
        assert_eq!(hold(&shop, &plan, "api-pr", &repos, &states), None);
        let held = hold(&shop, &plan, "web-pr", &repos, &states).unwrap();
        assert_eq!(
            (held.step.as_str(), held.repo.as_str()),
            ("api-pr", AZURE_API)
        );
        states.insert("api-pr".into(), done());
        assert_eq!(hold(&shop, &plan, "web-pr", &repos, &states), None);
    }

    #[test]
    fn a_named_host_matches_only_the_folders_of_its_own_host() {
        // The same name on two hosts is two repositories.
        let repos = ["Acme.GHE.com/acme/web", "https://github.com/acme/web"];
        let shop = project(&repos, None).unwrap();
        assert_eq!(shop.repos, ["acme.ghe.com/acme/web", "github.com/acme/web"]);
        let peers = [
            peer("ent", &[("web", "acme.ghe.com/acme/web")]),
            peer("pub", &[("web", "acme/web")]),
            peer("else", &[("web", "other.ghe.com/acme/web")]),
        ];
        assert_eq!(folders_of(&shop.repos[0], &peers), ["@ent:web"]);
        assert_eq!(folders_of(&shop.repos[1], &peers), ["@pub:web"]);
        assert_eq!(on_several_hosts(&shop, &peers), []);

        let mut squads = SquadStore::default();
        squads.set("both", strings(&["ent", "pub"])).unwrap();
        let plan = "project: shop
a @pub:web Change the public one
b @ent:web Change the enterprise one
c @else:web Change another
d #both:web Change either
a-pr after a pr @pub:web
b-pr after b pr @ent:web
";
        let plan = Plan::parse(plan).unwrap();
        let repos = plan_repos(&plan, &peers, &squads);
        // The squad's members share it from two hosts, so its host isn't known.
        assert_eq!(repos["d"].host, None);
        let states = BTreeMap::new();
        assert_eq!(
            hold(&shop, &plan, "a-pr", &repos, &states).unwrap().words(),
            "waits for the pull request of step b-pr in acme.ghe.com/acme/web to merge first: \
             acme.ghe.com/acme/web lands before github.com/acme/web in project shop"
        );
        let warned = warnings(&shop, &plan, &peers, &squads);
        let about: Vec<(&str, &str)> = warned
            .iter()
            .map(|p| {
                let message = p.message.split(", which").next().unwrap_or("");
                (p.step.as_deref().unwrap_or(""), message)
            })
            .collect();
        assert_eq!(
            about,
            [
                ("c", "its folder is linked to other.ghe.com/acme/web"),
                ("d", "its folder is linked to acme/web on several hosts"),
            ]
        );
    }

    #[test]
    fn a_pull_request_waits_for_one_whose_host_isnt_known_yet_at_its_earliest_place() {
        let shop = project(
            &["corp.ghe.com/acme/web", "acme/api", "github.com/acme/web"],
            None,
        )
        .unwrap();
        let peers = [
            peer("ent", &[("web", "corp.ghe.com/acme/web")]),
            peer("pub", &[("web", "acme/web"), ("api", "acme/api")]),
        ];
        let mut squads = SquadStore::default();
        squads.set("both", strings(&["ent", "pub"])).unwrap();
        let plan = |after: &str| {
            let text = format!(
                "project: shop\na @pub:api Change the API\nb #both:web Change either\n\
                 api-pr after a pr @pub:api\neither-pr after {after} pr #both:web\n"
            );
            Plan::parse(&text).unwrap()
        };
        let free = plan("b");
        let mut repos = plan_repos(&free, &peers, &squads);
        assert_eq!(repos["either-pr"].host, None);
        let states = BTreeMap::from([("either-pr".to_owned(), running())]);
        assert_eq!(
            hold(&shop, &free, "api-pr", &repos, &states)
                .unwrap()
                .words(),
            "waits for the pull request of step either-pr in corp.ghe.com/acme/web to merge \
             first: corp.ghe.com/acme/web lands before acme/api in project shop"
        );
        // Once a member takes it, its host is that member's.
        for (host, held) in [("github.com", false), ("corp.ghe.com", true)] {
            repos.get_mut("either-pr").unwrap().host = Some(host.into());
            let hold = hold(&shop, &free, "api-pr", &repos, &states);
            assert_eq!(hold.is_some(), held, "{host}");
        }

        // One that waits for the pull request itself doesn't hold it: neither would merge.
        let waits = plan("b,api-pr");
        let repos = plan_repos(&waits, &peers, &squads);
        assert_eq!(
            hold(&shop, &waits, "api-pr", &repos, &BTreeMap::new()),
            None
        );
    }

    #[test]
    fn a_bare_name_matches_on_any_host_and_the_hosts_it_is_on_are_told() {
        let shop = project(&["acme/web", "acme/api", "acme/.github"], None).unwrap();
        assert_eq!(shop.repos, ["acme/web", "acme/api", "acme/.github"]);
        let peers = [
            peer("pub", &[("web", "acme/web"), ("api", "acme/api")]),
            peer("ent", &[("web", "Acme.ghe.com/Acme/Web")]),
            peer("two", &[("web", "github.com/acme/web")]),
        ];
        assert_eq!(
            folders_of("acme/web", &peers),
            ["@pub:web", "@ent:web", "@two:web"]
        );
        assert_eq!(
            on_several_hosts(&shop, &peers),
            [(
                "acme/web".to_owned(),
                strings(&["acme.ghe.com", "github.com"])
            )]
        );
        assert_eq!(on_several_hosts(&shop, &peers[..1]), []);
        // Each form the owner is told to write is taken, and tells the two apart.
        let peers = [
            peer("pub", &[("meta", "acme/.github")]),
            peer("ent", &[("meta", "corp.ghe.com/acme/.github")]),
        ];
        let several = on_several_hosts(&shop, &peers);
        let [(slug, hosts)] = &several[..] else {
            panic!("{several:?}");
        };
        let forms = ["corp.ghe.com/acme/.github", "github.com/acme/.github"];
        let asked = shop.asks_host(slug, hosts);
        assert!(asked.contains(&forms.join(" or ")), "{asked}");
        assert_eq!(project(&forms, None).unwrap().repos, forms);
        assert_eq!(folders_of(forms[0], &peers), ["@ent:meta"]);
        assert_eq!(folders_of(forms[1], &peers), ["@pub:meta"]);
        // Both would be the one on acme.ghe.com.
        let both = refusal(&["acme/web", "acme.ghe.com/acme/web"], None);
        assert!(both.contains("name the host of each"), "{both}");
    }

    #[test]
    fn a_projects_repositories_are_refused_with_the_forms_they_take() {
        for wrong in [
            "web",
            "dev.azure.com/acme/shop",
            "https://acme/web",
            "a/b/c",
        ] {
            let error = refusal(&["acme/api", wrong], None);
            assert!(
                error.starts_with(&format!("{wrong:?} isn't a repository: write owner/repo, "))
                    && error.contains("host/owner/repo")
                    && error.contains("/_git/<repository>"),
                "{error}"
            );
        }
        let error = refusal(&["https://dev.azure.com/acme/shop"], None);
        assert!(error.contains("/_git/<repository>"), "{error}");
    }

    #[test]
    fn a_saved_projects_file_loads_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        let saved = r#"{
  "projects": [
    {
      "name": "shop",
      "repos": [
        "acme/infra",
        "Acme/web"
      ],
      "tracker": "Acme/web"
    }
  ]
}"#;
        std::fs::write(&path, saved).unwrap();
        let store = ProjectStore::load(&path).unwrap();
        let shop = store.find("shop").unwrap();
        assert_eq!(shop.repos, ["acme/infra", "Acme/web"]);
        assert_eq!(shop.tracker.as_deref(), Some("Acme/web"));
        let peers = [peer("dev", &[("web", "acme.ghe.com/acme/web")])];
        assert_eq!(folders_of(&shop.repos[1], &peers), ["@dev:web"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        // Another project's change keeps it as it was.
        assert_eq!(serde_json::to_string_pretty(&store).unwrap(), saved);
    }

    #[test]
    fn a_project_replaced_without_the_options_still_keeps_merges_and_sign_offs_with_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        let replace = |repos: &[&str], change: KeepsChange| {
            let shop = project(repos, None).unwrap();
            ProjectStore::update(&path, |store| Ok(store.replace(shop, change))).unwrap()
        };
        let new = replace(&["acme/web"], KeepsChange::default());
        assert!(new.keeps.is_unset());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("keeps"));

        let kept = OwnerKeeps {
            merge_owner: true,
            delegate_off: true,
        };
        let change = KeepsChange {
            merge: Some(MergeKept::Owner),
            delegate: Some(DelegateKept::Off),
        };
        assert_eq!(replace(&["acme/web"], change).keeps, kept);
        let replaced = replace(&["acme/web", "acme/api"], KeepsChange::default());
        assert_eq!(replaced.keeps, kept);
        let saved = ProjectStore::load(&path).unwrap();
        assert_eq!(saved.find("shop").unwrap(), &replaced);

        let back = KeepsChange {
            merge: Some(MergeKept::Default),
            delegate: Some(DelegateKept::Default),
        };
        assert!(replace(&["acme/web"], back).keeps.is_unset());
    }

    #[test]
    fn a_project_of_one_repository_is_created_and_its_plan_checks_out() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let solo = project(&["acme/web"], None).unwrap();
        ProjectStore::update(&profile.projects_path(), |store| {
            store.set(solo.clone());
            Ok(())
        })
        .unwrap();
        let saved = std::fs::read_to_string(profile.projects_path()).unwrap();
        assert!(!saved.contains("tracker"), "{saved}");

        let plan = "project: shop\nwork @dev:web issue=#7 Fix it\nship after work pr @dev:web\n";
        let plan = Plan::parse(plan).unwrap();
        assert_eq!(of_plan(&profile, &plan).unwrap(), Some(solo.clone()));
        crate::tracker::check_plan(&profile, &plan, &Default::default()).unwrap();
        let peers = [peer("dev", &[("web", "acme/web")])];
        assert!(warnings(&solo, &plan, &peers, &SquadStore::default()).is_empty());
    }

    #[test]
    fn a_projects_tracker_takes_the_forms_of_a_plans_tracker_and_no_azure_repos_url() {
        let error = refusal(&["acme/web"], Some(AZURE_API));
        assert!(
            error.contains("write ado:<organization>/<project>"),
            "{error}"
        );
        let form = error.rsplit(": ").next().unwrap();
        assert_eq!(form, "ado:acme/Shop App");
        for tracker in [form, "acme/tasks", "acme.ghe.com/acme/tasks"] {
            let shop = project(&["acme/web"], Some(tracker)).unwrap();
            assert_eq!(shop.tracker.as_deref(), Some(tracker));
        }
        let error = refusal(&["acme/web"], Some("dev.azure.com/acme/shop"));
        assert!(
            error.contains("write ado:<organization>/<project>"),
            "{error}"
        );
        let error = refusal(&["acme/web"], Some("tasks"));
        for form in ["owner/repo", "host/owner/repo", "ado:<organization>"] {
            assert!(error.contains(form), "{error}");
        }
    }
}
