//! The one place that says which issue a reference names (#4430): an issue as people write it,
//! in a plan, a draft or a message to Lead, becomes one host, repository and number
//! ([`IssueResolver`]), and is read there with the account connected to that repository
//! ([`ResolvedIssue::read`]).
//!
//! - `host/owner/repo#N` and `https://host/owner/repo/issues/N` are on that host, whatever the
//!   plan's project has.
//! - `owner/repo#N` that names a repository of the project is that repository on its host. Any
//!   other is on the run's tracker's host, else on the profile's: in a draft or a message in a
//!   project, on that of the tracker its plans go to. In one without a project it is on the
//!   profile's, wherever the linked tracker is, and so is the issue a run works on (`track:`) in
//!   a plan with neither a project nor a `tracker:`: it says where the run is tracked.
//! - `#N` in a project is in the tracker the project names, else in its only repository. The
//!   plan's own tracker says which only when it is the project's tracker or one of its
//!   repositories. Without a project it is in the run's tracker.
//!
//! A reference that could name several repositories is never guessed: the error lists each as
//! the reference to write. An account is only used on its own host, and a host with no account
//! gets no request.
//!
//! What was read says who can read its repository, and whether its text may go to a tracker
//! ([`IssueRead::may_go_to_tracker`], the privacy guard's rule, see [`super::guard`]) or to a
//! member ([`IssueRead::may_go_to_peer`], the rule that work stays on managed machines, see
//! [`crate::work_guard`]).

use iroh::EndpointId;

use super::guard::{Exposed, Place, Visibility, exposed};
use super::mapping::{first_hosts, issues_credentials, own_host, repo_hosts, same_repo};
use super::*;
use crate::plan::IssueKey;
use crate::project::Project;
use crate::repo_account::{Cli, RepoHost, RepoRef};
use crate::work_guard::{WORK_REPOS_STAY, WorkAccounts, not_managed};

/// The forms an issue is named in, as errors say them.
pub const ISSUE_FORMS: &str =
    "#N, owner/repo#N, host/owner/repo#N or https://host/owner/repo/issues/N";

/// The issue `text` names, in any of [`ISSUE_FORMS`] (an address with or without an anchor or a
/// query). None when it isn't a reference, such as a new issue's title. An error when it is one
/// written wrong: a host's repository or a web address is never taken for a title.
pub fn parse_issue_ref(text: &str) -> Result<Option<NamedIssue>> {
    let text = text.trim();
    if let Some(issue) = NamedIssue::parse(text) {
        return Ok(Some(issue));
    }
    let (first, words) = text
        .split_once(char::is_whitespace)
        .map_or((text, ""), |(first, words)| (first, words.trim()));
    let unscheme = |scheme: &str| {
        let start = first.get(..scheme.len())?;
        start
            .eq_ignore_ascii_case(scheme)
            .then(|| &first[scheme.len()..])
    };
    let web = unscheme("https://").or_else(|| unscheme("http://"));
    let address = web.unwrap_or(first);
    let path = address.split(['?', '#']).next().unwrap_or_default();
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if let [host, owner, repo, "issues", number] = parts.as_slice()
        && (web.is_some() || host.contains('.'))
    {
        if !words.is_empty() {
            bail!("{first} is an issue's address: write it alone, not followed by {words:?}");
        }
        return hosted(text, host, &format!("{owner}/{repo}"), number).map(Some);
    }
    if web.is_some() {
        if words.is_empty() {
            let host = parts.first().copied().unwrap_or_default();
            not_azure(text, host)?;
            bail!("{text:?} isn't an issue's address: write {ISSUE_FORMS}");
        }
        return Ok(None);
    }
    let (named, number) = text.split_once('#').unwrap_or((text, ""));
    match crate::plan::split_tracker_host(named.trim_end()) {
        (Some(host), slug) if crate::plan::valid_tracker_repo(named.trim_end()) => {
            hosted(text, host, slug, number.trim()).map(Some)
        }
        _ => Ok(None),
    }
}

/// Issue `number` of `slug` on `host`, which `text` names.
fn hosted(text: &str, host: &str, slug: &str, number: &str) -> Result<NamedIssue> {
    not_azure(text, host)?;
    if !crate::plan::valid_tracker_repo(&format!("{host}/{slug}")) {
        bail!("{text:?} names no repository on a GitHub host: write {ISSUE_FORMS}");
    }
    let number = Some(number)
        .filter(|number| number.bytes().all(|digit| digit.is_ascii_digit()))
        .and_then(crate::plan::issue_number)
        .with_context(|| format!("{text:?} needs an issue number: write {ISSUE_FORMS}"))?;
    Ok(NamedIssue::Hosted {
        host: host.to_ascii_lowercase(),
        repo: slug.to_owned(),
        number,
    })
}

fn not_azure(text: &str, host: &str) -> Result<()> {
    if RepoHost::of_host(host) == RepoHost::AzureRepos {
        bail!(
            "{text:?} is on Azure DevOps, which has no GitHub issues: name a work item as \
             ado:<organization>/<project>#N in track:"
        );
    }
    Ok(())
}

/// A GitHub repository of a project.
#[derive(Debug, Clone)]
struct Member {
    slug: String,
    /// The hosts it is on: the one the project names, else each known for it. Empty when none
    /// is.
    hosts: Vec<String>,
    /// Whether the project names its host; else it is the repository of its slug on any host.
    named: bool,
}

impl Member {
    fn is(&self, repo: &RepoRef) -> bool {
        self.slug.eq_ignore_ascii_case(&repo.slug)
            && (!self.named
                || self
                    .hosts
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(&repo.host)))
    }

    /// Its issue `number`, as the references that name it on each host it is on.
    fn forms(&self, number: u64) -> Vec<String> {
        if self.hosts.is_empty() {
            return vec![format!("{}#{number}", self.slug)];
        }
        let slug = &self.slug;
        let form = |host: &String| format!("{host}/{slug}#{number}");
        self.hosts.iter().map(form).collect()
    }
}

/// What a project says of the issues named in it.
#[derive(Debug, Clone)]
struct InProject {
    name: String,
    /// The tracker it names, if it names one.
    tracker: Option<String>,
    /// Its repositories on GitHub, in its order.
    repos: Vec<Member>,
}

impl InProject {
    fn new(project: &Project, known: impl Fn(&str) -> Vec<String>) -> Self {
        let mut repos = Vec::new();
        for repo in &project.repos {
            let (slug, hosts) = crate::project::slug_and_hosts(repo, &[]);
            let named = !hosts.is_empty();
            if hosts
                .iter()
                .any(|host| RepoHost::of_host(host) == RepoHost::AzureRepos)
            {
                continue;
            }
            let hosts = if named { hosts } else { known(&slug) };
            repos.push(Member {
                slug,
                hosts: hosts.iter().map(|h| h.to_ascii_lowercase()).collect(),
                named,
            });
        }
        Self {
            name: project.name.clone(),
            tracker: project.tracker.clone(),
            repos,
        }
    }

    /// The GitHub repository it names as its tracker, on the host it names, else on `own`.
    fn github_tracker(&self, own: &str) -> Option<RepoRef> {
        let tracker = self.tracker.as_deref().filter(|t| !names_boards(t))?;
        let (host, slug) = crate::plan::split_tracker_host(tracker);
        Some(RepoRef {
            host: host.unwrap_or(own).to_ascii_lowercase(),
            slug: slug.to_owned(),
        })
    }

    /// The repository of issue `number` among `members`: an error that asks which when it could
    /// be in several, saying why with `several`.
    fn one(
        &self,
        members: &[&Member],
        number: u64,
        own: &str,
        several: &str,
    ) -> Result<Option<Placed>> {
        let placed = match members {
            [] => return Ok(None),
            [member] => match member.hosts.as_slice() {
                [] => Placed::guessed(own, &member.slug),
                [host] => Placed::known(host, &member.slug),
                _ => return Err(self.asks(members, number, several)),
            },
            _ => return Err(self.asks(members, number, several)),
        };
        Ok(Some(placed))
    }

    fn asks(&self, members: &[&Member], number: u64, several: &str) -> anyhow::Error {
        let forms: Vec<String> = members.iter().flat_map(|m| m.forms(number)).collect();
        let (last, rest) = forms.split_last().expect("asks of several repositories");
        anyhow!(
            "{several}: write which issue you mean, {} or {last}",
            rest.join(", ")
        )
    }
}

/// The repository an issue is in.
#[derive(Debug, Clone)]
struct Placed {
    repo: RepoRef,
    /// Whether the reference, the project or the profile's records say its host, rather than
    /// the run's tracker or the profile's own host standing in for it.
    known: bool,
}

impl Placed {
    fn known(host: &str, slug: &str) -> Self {
        Self {
            repo: RepoRef {
                host: host.to_ascii_lowercase(),
                slug: slug.to_owned(),
            },
            known: true,
        }
    }

    fn guessed(host: &str, slug: &str) -> Self {
        Self {
            known: false,
            ..Self::known(host, slug)
        }
    }
}

/// Says which issue each reference of a plan, a draft or a message names (see the module's
/// documentation for the rules).
#[derive(Debug, Clone)]
pub struct IssueResolver<'a> {
    profile: &'a Profile,
    project: Option<InProject>,
    /// The tracker the plan itself names.
    named: Option<RepoRef>,
    /// Where the run is tracked, or would be: a bare number's repository without a project, and
    /// the host of a repository named without one outside the project.
    default: Option<RepoRef>,
    /// Why where the project's plans are tracked isn't known, when it isn't.
    unsettled: Option<String>,
    /// Whether a repository named without a host is on the profile's, not `default`'s: people
    /// write a draft's or a message's outside a project, before any run has a tracker, and a
    /// run's own issue names its tracker (see [`super::linking::named_tracker`]).
    on_own_host: bool,
}

impl<'a> IssueResolver<'a> {
    /// For a draft or a message in `project`, if it names one, with `peers` connected: they
    /// report which hosts the project's repositories are on. Without a project, bare numbers are
    /// in the tracker linked to `profile`, and `owner/repo#N` is on the profile's GitHub host.
    /// In one, a repository outside it is on the host its plans are tracked on, as a plan's step
    /// has it (see [`Self::for_steps`]).
    pub fn new(
        profile: &'a Profile,
        project: Option<&Project>,
        peers: &[PeerInfo],
    ) -> Result<Self> {
        let (default, unsettled) = match project {
            Some(_) => match unnamed_tracker(profile, project, peers) {
                Ok(tracker) => (tracker, None),
                Err(why) => (None, Some(format!("{why:#}"))),
            },
            None => {
                let linked = TrackerConfig::load(&Slot::Main.path(profile))?;
                let linked = linked.map(|config| RepoRef {
                    host: config.host.to_ascii_lowercase(),
                    slug: config.repo,
                });
                (linked, None)
            }
        };
        let project = project.map(|project| {
            let hosts = repo_hosts(profile, project, peers, &[]);
            InProject::new(project, |slug| hosts_in(&hosts, slug).unwrap_or_default())
        });
        Ok(Self {
            profile,
            on_own_host: project.is_none(),
            project,
            named: None,
            default,
            unsettled,
        })
    }

    /// For the issues of `plan`'s steps (`issue=`), whose run works in `repos` (see
    /// [`work_repositories`]). [`Self::for_run_issue`] says its run's own, which in a project
    /// doesn't say where a bare number is: only the plan's `tracker:` does.
    pub fn for_steps(profile: &'a Profile, plan: &Plan, repos: &WorkRepos) -> Result<Self> {
        let default = match run_tracker(profile, plan, repos)? {
            Some(tracker) => Some(tracker),
            None => plans_tracker(profile, plan, repos)?,
        };
        Ok(Self {
            default,
            on_own_host: false,
            ..Self::for_run_issue(profile, plan, repos)?
        })
    }

    /// For the issue `plan`'s run works on (`track:`), whose run works in `repos`: it says where
    /// the run is tracked, so only the plan's `tracker:` and its project say where it is.
    pub fn for_run_issue(profile: &'a Profile, plan: &Plan, repos: &WorkRepos) -> Result<Self> {
        let project = crate::project::of_plan(profile, plan)?.map(|project| {
            InProject::new(&project, |slug| {
                hosts_in(&repos.repo_hosts, slug)
                    .unwrap_or_else(|| first_hosts(profile, slug, &[], &repos.known))
            })
        });
        let named = plan
            .tracker
            .as_deref()
            .filter(|tracker| !names_boards(tracker))
            .map(|tracker| {
                let (host, slug) = crate::plan::split_tracker_host(tracker);
                RepoRef {
                    host: host.map_or_else(|| own_host(profile), str::to_ascii_lowercase),
                    slug: slug.to_owned(),
                }
            });
        let default = match (&named, &project) {
            (None, None) => Slot::default_for_plan(profile, plan)?.map(|(_, config)| RepoRef {
                host: config.host.to_ascii_lowercase(),
                slug: config.repo,
            }),
            _ => None,
        };
        Ok(Self {
            profile,
            on_own_host: project.is_none() && named.is_none(),
            project,
            named,
            default,
            unsettled: None,
        })
    }

    /// The issue `text` names, in any of [`ISSUE_FORMS`] (see [`Self::resolve`]).
    pub fn resolve_text(&self, text: &str) -> Result<ResolvedIssue> {
        let issue = parse_issue_ref(text)?
            .with_context(|| format!("{text:?} names no issue: write {ISSUE_FORMS}"))?;
        self.resolve(&issue)
    }

    /// The one issue `issue` names. An error when it could be in several of the project's
    /// repositories, which lists each as the reference to write, or when the repository it is in
    /// has no account connected on its host. Asks no host.
    pub fn resolve(&self, issue: &NamedIssue) -> Result<ResolvedIssue> {
        let placed = self.placed(issue)?;
        if placed.known {
            super::mapping::tracker_account(self.profile, &placed.repo.host, &placed.repo.slug)
                .with_context(|| format!("{issue} can't be read"))?;
        }
        Ok(ResolvedIssue {
            repo: placed.repo,
            number: issue.number(),
        })
    }

    /// [`Self::resolve`], whether or not an account can read it.
    pub fn place(&self, issue: &NamedIssue) -> Result<ResolvedIssue> {
        Ok(ResolvedIssue {
            repo: self.placed(issue)?.repo,
            number: issue.number(),
        })
    }

    /// The reference to write for `issue` in a plan: `owner/repo#N` when it is on the profile's
    /// GitHub host and a plan, whose tracker may be on another host, takes that for it too, else
    /// with its host. Never a bare number, which the plan's own tracker could place elsewhere.
    pub fn name(&self, issue: &ResolvedIssue) -> NamedIssue {
        let (repo, number) = (issue.repo.slug.clone(), issue.number);
        let short = NamedIssue::Qualified { repo, number };
        let in_plan = Self {
            on_own_host: false,
            ..self.clone()
        };
        if issue
            .repo
            .host
            .eq_ignore_ascii_case(&own_host(self.profile))
            && in_plan.place(&short).is_ok_and(|placed| placed.same(issue))
        {
            return short;
        }
        issue.hosted()
    }

    fn placed(&self, issue: &NamedIssue) -> Result<Placed> {
        match issue {
            NamedIssue::Hosted { host, repo, .. } => Ok(Placed::known(host, repo)),
            NamedIssue::Qualified { repo, number } => self.qualified(repo, *number),
            NamedIssue::Local(number) => self.bare(*number),
        }
    }

    fn qualified(&self, slug: &str, number: u64) -> Result<Placed> {
        let own = own_host(self.profile);
        if let Some(project) = &self.project {
            let alike: Vec<&Member> = project
                .repos
                .iter()
                .filter(|member| member.slug.eq_ignore_ascii_case(slug))
                .collect();
            let several = format!("project {} has {slug} on several hosts", project.name);
            if let Some(placed) = project.one(&alike, number, &own, &several)? {
                return Ok(placed);
            }
            if let Some(tracker) = project.github_tracker(&own)
                && tracker.slug.eq_ignore_ascii_case(slug)
            {
                return Ok(Placed::known(&tracker.host, &tracker.slug));
            }
        }
        if let Some(why) = &self.unsettled {
            bail!("{slug}#{number} doesn't say its host: write host/{slug}#{number} ({why})");
        }
        let tracker = self.default.as_ref().or(self.named.as_ref());
        let tracker = tracker.filter(|_| !self.on_own_host);
        Ok(Placed::guessed(tracker.map_or(&own, |t| &t.host), slug))
    }

    fn bare(&self, number: u64) -> Result<Placed> {
        let Some(project) = &self.project else {
            let tracker = self.named.as_ref().or(self.default.as_ref());
            let tracker = tracker.with_context(|| {
                format!(
                    "#{number} names no repository, and no tracker says which: write {ISSUE_FORMS}"
                )
            })?;
            return Ok(Placed::guessed(&tracker.host, &tracker.slug));
        };
        let own = own_host(self.profile);
        let tracker = project.github_tracker(&own);
        if let Some(named) = &self.named
            && (tracker.as_ref().is_some_and(|t| same_repo(t, named))
                || project.repos.iter().any(|member| member.is(named)))
        {
            return Ok(Placed::known(&named.host, &named.slug));
        }
        if let Some(tracker) = tracker {
            return Ok(Placed::known(&tracker.host, &tracker.slug));
        }
        let name = &project.name;
        if let Some(boards) = &project.tracker {
            bail!(
                "project {name} is tracked in Azure Boards ({boards}), where #{number} names no \
                 GitHub issue: write owner/repo#{number}"
            );
        }
        let all: Vec<&Member> = project.repos.iter().collect();
        let several = format!(
            "#{number} could be in any repository of project {name}, which names no tracker"
        );
        project.one(&all, number, &own, &several)?.with_context(|| {
            format!(
                "project {name} has no repository on GitHub for #{number} to be in: write \
                     owner/repo#{number}"
            )
        })
    }
}

/// The repositories of the issues a plan names for its steps (`issue=`), as [`IssueResolver`]
/// says them: what a run reads and updates them in, and what the privacy guard and its pull
/// requests hold them to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssuePlaces {
    /// Each step's. A step whose reference could name several has none, nor has a bare number
    /// no project nor tracker of the plan places.
    steps: BTreeMap<String, RepoRef>,
    /// Whether the plan is in a project, which places its references. Otherwise they are the
    /// run's tracker's, or on its host.
    in_project: bool,
    /// The repository of a bare number in the plan's project.
    bare: Option<RepoRef>,
}

impl IssuePlaces {
    /// Those of `plan`, whose run works in `repos`.
    pub(super) fn of(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Self {
        let mut places = Self {
            in_project: plan.project.is_some(),
            ..Self::default()
        };
        let Ok(resolver) = IssueResolver::for_steps(profile, plan, repos) else {
            return places;
        };
        for step in &plan.steps {
            if let Some(issue) = &step.issue
                // Only its run's tracker, if it has one, says where it is.
                && (places.in_project || issue.repo().is_some() || plan.tracking_repo().is_some())
                && let Ok(found) = resolver.place(issue)
            {
                places.steps.insert(step.id.clone(), found.repo);
            }
        }
        if places.in_project {
            places.bare = resolver.bare(1).ok().map(|placed| placed.repo);
        }
        places
    }

    /// The repository of the issue `step` names, whether or not its run is tracked.
    pub(crate) fn named(&self, step: &str) -> Option<&RepoRef> {
        self.steps.get(step)
    }

    /// Whether the plan's project should say which repository the issue `step` names is in, but
    /// doesn't: it could be in several, or the project isn't known.
    pub(crate) fn unknown(&self, step: &str) -> bool {
        self.in_project && !self.steps.contains_key(step)
    }

    /// The repository of the issue `step` names, in a run tracked in `tracker`: none when it
    /// names none, or when which one isn't known.
    pub(crate) fn step(&self, step: &Step, tracker: &RepoRef) -> Option<RepoRef> {
        let issue = step.issue.as_ref()?;
        if self.in_project {
            return self.steps.get(&step.id).cloned();
        }
        Some(RepoRef {
            host: issue.host().unwrap_or(&tracker.host).to_ascii_lowercase(),
            slug: issue.repo().unwrap_or(&tracker.slug).to_owned(),
        })
    }

    /// The repository, as `tracker` names it, and number of the issue each step of `plan`
    /// names, in a run tracked in `tracker`: an error for one that isn't on its host, as the
    /// issue of the same name and number there is another one.
    pub(super) fn on_host_of(
        &self,
        plan: &Plan,
        tracker: &RepoRef,
    ) -> Result<BTreeMap<String, (String, u64)>> {
        let mut named = BTreeMap::new();
        for step in &plan.steps {
            let Some(issue) = &step.issue else { continue };
            let repo = self.step(step, tracker).with_context(|| {
                format!(
                    "step {}: it isn't known which repository {issue} is in",
                    step.id
                )
            })?;
            if !repo.host.eq_ignore_ascii_case(&tracker.host) {
                bail!(
                    "step {}: {issue} is in {repo}, but the run is tracked in {tracker}, and a \
                     run's issues are all on one host",
                    step.id
                );
            }
            let slug = match same_repo(&repo, tracker) {
                true => tracker.slug.clone(),
                false => repo.slug,
            };
            named.insert(step.id.clone(), (slug, issue.number()));
        }
        Ok(named)
    }

    /// The repository a bare number names in the words of a run tracked in `tracker`.
    pub(super) fn bare(&self, tracker: &RepoRef) -> Option<RepoRef> {
        match self.in_project {
            true => self.bare.clone(),
            false => Some(tracker.clone()),
        }
    }
}

fn hosts_in(known: &[(String, Vec<String>)], slug: &str) -> Option<Vec<String>> {
    known
        .iter()
        .find(|(repo, _)| repo.eq_ignore_ascii_case(slug))
        .map(|(_, hosts)| hosts.clone())
}

/// The one issue a reference names (see [`IssueResolver::resolve`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedIssue {
    pub repo: RepoRef,
    pub number: u64,
}

impl std::fmt::Display for ResolvedIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.repo, self.number)
    }
}

impl ResolvedIssue {
    /// Whether it is `other`, whatever their case.
    pub fn same(&self, other: &Self) -> bool {
        self.key() == other.key()
    }

    /// The reference to it that names its host.
    pub(crate) fn hosted(&self) -> NamedIssue {
        NamedIssue::Hosted {
            host: self.repo.host.to_ascii_lowercase(),
            repo: self.repo.slug.clone(),
            number: self.number,
        }
    }

    /// What tells it from any other issue.
    pub(super) fn key(&self) -> IssueKey {
        (
            Some(self.repo.host.to_ascii_lowercase()),
            Some(self.repo.slug.to_ascii_lowercase()),
            self.number,
        )
    }

    /// Reads it and its comments on its host, with the account connected to its repository
    /// there, its token from gh (`cli`) or the OS credential store. Without such an account it
    /// says to connect one, and asks no host.
    pub async fn read(&self, profile: &Profile, cli: &Cli) -> Result<IssueRead> {
        self.read_now(profile, cli)
            .await
            .with_context(|| format!("reading {self}"))
    }

    /// It as `read` already, by an Inbox handler: only who can read its repository is asked.
    /// While that can't be read, it counts as private (see [`IssueRead::private`]).
    pub(crate) async fn given(
        &self,
        profile: &Profile,
        cli: &Cli,
        read: IssueForDraft,
    ) -> IssueRead {
        let tracker = connect(profile, &self.repo, cli).await.ok();
        IssueRead {
            issue: self.clone(),
            title: String::new(),
            url: String::new(),
            text: read.text,
            comments: String::new(),
            parent: read.parent.map(|parent| self.beside(&parent)),
            labels: read.labels,
            readers: tracker.as_ref().and_then(readers_of),
        }
    }

    /// The issue `named` relative to this one: in its repository unless it names another, on
    /// its host.
    fn beside(&self, named: &NamedIssue) -> Self {
        Self {
            repo: RepoRef {
                host: self.repo.host.clone(),
                slug: named.repo().unwrap_or(&self.repo.slug).to_owned(),
            },
            number: named.number(),
        }
    }

    async fn read_now(&self, profile: &Profile, cli: &Cli) -> Result<IssueRead> {
        let tracker = connect(profile, &self.repo, cli).await?;
        self.read_in(&tracker).await
    }

    /// [`Self::read`], with its state, its sub-issues and the issues it needs, as a lead session
    /// reads an issue.
    pub(crate) async fn read_with_detail(
        &self,
        profile: &Profile,
        cli: &Cli,
    ) -> Result<(IssueRead, IssueDetail)> {
        let read = async {
            let tracker = connect(profile, &self.repo, cli).await?;
            let read = self.read_in(&tracker).await?;
            let detail = tracker
                .issue_detail(self.number)
                .await?
                .with_context(|| format!("there is no issue #{} in {}", self.number, self.repo))?;
            anyhow::Ok((read, detail))
        };
        read.await.with_context(|| format!("reading {self}"))
    }

    /// Comments `comment` on it and closes it as completed (see [`Tracker::close_completed`]),
    /// with the account connected to its repository; returns its address.
    pub(crate) async fn close_completed(
        &self,
        profile: &Profile,
        cli: &Cli,
        comment: &str,
    ) -> Result<String> {
        let RepoRef { host, slug } = &self.repo;
        let (_, config) = Slot::for_repo(profile, slug, host, Slot::Main)?;
        connect_as(profile, config, cli)
            .await?
            .close_completed(self.number, comment)
            .await
    }

    /// Checks that its text may go to `peer`, another member, else says why not (see
    /// [`issues_may_go_to_peer`]).
    pub fn may_go_to_peer(&self, profile: &Profile, peer: &EndpointId) -> Result<()> {
        issues_may_go_to_peer(profile, &self.repo, peer)
    }

    /// Why its text, read before, may not go to `tracker` (see
    /// [`IssueRead::may_go_to_tracker`]), when its repository isn't public: who can read both is
    /// read now. None when it may.
    pub(crate) async fn kept_out_of(
        &self,
        profile: &Profile,
        tracker: &TrackerRef,
        cli: &Cli,
    ) -> Option<String> {
        let own = TrackerRef::Github {
            host: self.repo.host.clone(),
            repo: self.repo.slug.clone(),
        };
        if tracker.same(&own) {
            return None;
        }
        let read = self.given(profile, cli, IssueForDraft::default()).await;
        if !read.private() {
            return None;
        }
        let kept = read.may_go_to_tracker(profile, tracker, cli).await;
        kept.err().map(|why| format!("{why:#}"))
    }

    async fn read_in(&self, tracker: &Tracker) -> Result<IssueRead> {
        let number = self.number;
        let issue = tracker
            .issues(&[number])
            .await?
            .remove(&number)
            .with_context(|| format!("there is no issue #{number} in {}", self.repo))?;
        let comments = tracker
            .discussions(&self.repo.slug, &[number])
            .await
            .context("reading its comments")?
            .remove(&number)
            .context("GitHub didn't answer with its comments")?
            .text(&issue.url);
        let (title, url) = (issue.title.clone(), issue.url.clone());
        let draft = tracker.for_draft(issue);
        Ok(IssueRead {
            issue: self.clone(),
            title,
            url,
            text: draft.text,
            comments,
            parent: draft.parent.map(|parent| self.beside(&parent)),
            labels: draft.labels,
            readers: readers_of(tracker),
        })
    }
}

/// Checks that the titles and texts of `repo`'s issues may go to `peer`, another member, else
/// says why not (#2311): a work repository's (see [`WorkAccounts::reason`]) go only to managed
/// machines. Asks no host.
pub(crate) fn issues_may_go_to_peer(
    profile: &Profile,
    repo: &RepoRef,
    peer: &EndpointId,
) -> Result<()> {
    let Some(reason) = WorkAccounts::or_strict(profile).reason_of(repo) else {
        return Ok(());
    };
    let trust = profile.trust().with_context(|| {
        format!(
            "couldn't check whether the member's machine is managed, so it doesn't get {repo}'s \
             issues"
        )
    })?;
    match not_managed(trust.management_by_id(peer)) {
        None => Ok(()),
        Some(machine) => bail!(
            "{repo} is a work repository ({reason}), and the member runs on {machine}: \
             {WORK_REPOS_STAY}"
        ),
    }
}

/// The reference that names issue `number` of `slug` on `host` in any draft of `profile`'s (see
/// [`IssueResolver::name`]): with its host unless that is the profile's.
pub(crate) fn named_on(profile: &Profile, host: &str, slug: &str, number: u64) -> NamedIssue {
    let issue = ResolvedIssue {
        repo: RepoRef {
            host: host.to_ascii_lowercase(),
            slug: slug.to_owned(),
        },
        number,
    };
    match IssueResolver::new(profile, None, &[]) {
        Ok(resolver) => resolver.name(&issue),
        Err(_) => issue.hosted(),
    }
}

/// The issues a plan that waits or runs works on, each once: the one it tracks its run on
/// (`track: #N`), then those its steps name (`issue=`), each in the repository its run takes it
/// to be in (see [`issues_in_run`]). In a run nothing tracks, a step's bare number is in the
/// repository that step works in.
pub(crate) fn issues_of_plan(
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<ResolvedIssue> {
    if !plan.names_issues() {
        return Vec::new();
    }
    let works_in = |plan: &Plan| work_repositories(profile, plan, peers, squads);
    let repos = works_in(plan);
    let tracker = run_tracker(profile, plan, &repos).ok().flatten();
    issues_in_run(profile, plan, &repos, tracker.as_ref(), |step| {
        let alone = Plan {
            steps: vec![step.clone()],
            ..plan.clone()
        };
        works_in(&alone).one()
    })
}

/// [`issues_of_plan`] for a run that works in `repos` and is tracked in `tracker`; `alone` gives
/// the repository of a step's number that neither the plan nor a tracker places. An issue that
/// could be in several repositories of the plan's project is left out.
pub(crate) fn issues_in_run(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
    tracker: Option<&RepoRef>,
    alone: impl Fn(&Step) -> Option<RepoRef>,
) -> Vec<ResolvedIssue> {
    let run = plan.run_issue().zip(tracker).map(|(issue, tracker)| {
        let (repo, number) = (tracker.clone(), issue.number());
        ResolvedIssue { repo, number }
    });
    let steps = plan.steps.iter().filter_map(|step| {
        let issue = step.issue.as_ref()?;
        let repo = match (repos.issues.named(&step.id), tracker) {
            (Some(repo), _) => repo.clone(),
            (None, Some(tracker)) => repos.issues.step(step, tracker)?,
            (None, None) if repos.issues.unknown(&step.id) => return None,
            (None, None) => match issue.repo() {
                Some(slug) => RepoRef {
                    host: issue
                        .host()
                        .map_or_else(|| own_host(profile), str::to_owned),
                    slug: slug.to_owned(),
                },
                None => alone(step)?,
            },
        };
        let number = issue.number();
        Some(ResolvedIssue { repo, number })
    });
    let mut issues: Vec<ResolvedIssue> = Vec::new();
    for issue in run.into_iter().chain(steps) {
        if !issues.iter().any(|one| one.same(&issue)) {
            issues.push(issue);
        }
    }
    issues
}

/// Where an issue a saved run's plan names is, as far as what is saved of the run says: its
/// host, if that is known, its repository and its number.
pub(crate) type SavedIssue = (Option<String>, String, u64);

/// The issues `plan` names (see [`issues_of_plan`]), as its run, `tracked` if it was, recorded
/// them: never the issues it filed for its steps. None when what is saved doesn't say which
/// repository one of them is in, as for one its project places: the profile does.
pub(crate) fn saved_issues(plan: &Plan, tracked: Option<&TrackedRun>) -> Option<Vec<SavedIssue>> {
    if tracked.is_some_and(TrackedRun::in_boards) {
        return Some(Vec::new());
    }
    let run = tracked.and_then(|t| t.issue.as_ref()?.location());
    let filed = run.or_else(|| tracked?.steps.values().find_map(IssueRef::location));
    let host = plan.tracking_host().or(filed.map(|(host, _)| host));
    let repo = plan
        .tracking_repo()
        .or_else(|| tracked?.repo.as_deref())
        .or(filed.map(|(_, repo)| repo));
    let saved = |issue: &NamedIssue, recorded: Option<(&str, &str)>| -> Option<SavedIssue> {
        let (host, repo) = match (recorded, issue) {
            (Some((host, repo)), _) => (Some(host), repo),
            (None, NamedIssue::Hosted { host, repo, .. }) => (Some(host.as_str()), repo.as_str()),
            (None, _) if plan.project.is_some() => return None,
            (None, _) => (host, issue.repo().or(repo)?),
        };
        Some((host.map(str::to_owned), repo.to_owned(), issue.number()))
    };
    let own = plan.run_issue().map(|issue| saved(issue, run));
    let steps = plan.steps.iter().filter_map(|step| {
        let issue = step.issue.as_ref()?;
        let recorded = tracked
            .and_then(|t| t.steps.get(&step.id))
            .filter(|filed| filed.number == issue.number())
            .and_then(IssueRef::location);
        Some(saved(issue, recorded))
    });
    own.into_iter().chain(steps).collect()
}

/// How a lead session names repository `slug` on `host`: `owner/name` on the profile's own host
/// (`own`), else with its host.
pub(crate) fn repo_on(own: &str, host: &str, slug: &str) -> String {
    match host.eq_ignore_ascii_case(own) {
        true => slug.to_owned(),
        false => format!("{}/{slug}", host.to_ascii_lowercase()),
    }
}

/// [`repo_on`] of the repository `issue`'s address says it is in.
pub(crate) fn repo_of_issue(own: &str, issue: &IssueRef) -> Option<String> {
    let (host, slug) = issue.location()?;
    Some(repo_on(own, host, slug))
}

/// Who can read `tracker`'s repository; none when GitHub didn't say.
fn readers_of(tracker: &Tracker) -> Option<Readers> {
    tracker.visibility.as_deref().and_then(Readers::of_github)
}

/// GitHub's API on `repo`'s host, with the account its issues are reached with. Without one it
/// says to connect it, and asks no host.
pub(crate) async fn issues_api(profile: &Profile, repo: &RepoRef, cli: &Cli) -> Result<GhApi> {
    let creds = issues_credentials(profile, &repo.host, &repo.slug, cli).await?;
    Ok(GhApi::with_cli(creds, cli.clone()))
}

/// `repo`'s issues, reached with the account connected to it on its host.
async fn connect(profile: &Profile, repo: &RepoRef, cli: &Cli) -> Result<Tracker> {
    let config = TrackerConfig {
        repo: repo.slug.clone(),
        host: repo.host.clone(),
        project: None,
        open_runs: Vec::new(),
        accepted_reopens: BTreeMap::new(),
        hide_plan_details: false,
        new_issues: NewIssues::default(),
    };
    connect_as(profile, config, cli).await
}

async fn connect_as(profile: &Profile, config: TrackerConfig, cli: &Cli) -> Result<Tracker> {
    let repo = RepoRef {
        host: config.host.clone(),
        slug: config.repo.clone(),
    };
    let api = issues_api(profile, &repo, cli).await?;
    Tracker::connect(Arc::new(api), config).await
}

/// An issue as read on its host (see [`ResolvedIssue::read`]). People wrote its texts: a model
/// gets them as external content.
#[derive(Debug, Clone)]
pub struct IssueRead {
    pub issue: ResolvedIssue,
    /// As written: a model gets `text`, which has it too.
    pub title: String,
    pub url: String,
    /// Its title and body, secrets redacted and cut, as a drafter reads them.
    pub text: String,
    /// The comments people wrote on it, newest first, secrets redacted and cut; empty when there
    /// are none.
    pub comments: String,
    /// The issue it is a sub-issue of, on the same host.
    pub parent: Option<ResolvedIssue>,
    pub labels: Vec<String>,
    /// Who can read its repository; none when GitHub didn't say.
    readers: Option<Readers>,
}

impl IssueRead {
    /// Whether its repository is private: not everyone can read it, or who can isn't known.
    pub fn private(&self) -> bool {
        self.readers != Some(Readers::Public)
    }

    /// Checks that its text may go to `tracker`, else says why not, by the privacy guard's rule
    /// for a run in its repository (see [`super::guard`]): its own repository, or one no more
    /// people can read, on its host unless the owner mapped its repository there. A public
    /// tracker never gets a private repository's text, and a repository whose readers aren't
    /// known counts as private.
    pub async fn may_go_to_tracker(
        &self,
        profile: &Profile,
        tracker: &TrackerRef,
        cli: &Cli,
    ) -> Result<()> {
        let place = match tracker {
            TrackerRef::Own | TrackerRef::Off => return Ok(()),
            TrackerRef::Github { host, repo } => Place::Github {
                host: host.to_ascii_lowercase(),
                repo: repo.clone(),
            },
            TrackerRef::Boards { project } => Place::Boards {
                project: BoardsProject::parse(project)?,
                repo: None,
            },
        };
        let (issue, repo) = (&self.issue, &self.issue.repo);
        if !place.on_host_of(repo) && !super::guard::mapped_to(profile, repo, &place) {
            bail!(
                "{issue} is on {}, and {place} is on another host, which {repo} isn't mapped to: \
                 its text stays on its host",
                repo.host
            );
        }
        let seen = AsRead {
            profile,
            cli,
            read: self,
        };
        let exposed = exposed(&place, std::slice::from_ref(repo), &seen)
            .await
            .with_context(|| {
                format!("couldn't check who can read {place}, so it doesn't get {issue}")
            })?;
        match exposed.map(|(_, why)| why) {
            None => Ok(()),
            Some(Exposed::More { readers, tracker }) => bail!(
                "{repo} is {}, but {place} is {}: more people could read {issue} there than can \
                 read its repository",
                readers.word(),
                tracker.word()
            ),
            Some(Exposed::Unread { error, tracker }) => bail!(
                "{error:#}, so {repo} counts as private, and {place}, which is {}, doesn't get \
                 {issue}",
                tracker.word()
            ),
        }
    }

    /// [`ResolvedIssue::may_go_to_peer`].
    pub fn may_go_to_peer(&self, profile: &Profile, peer: &EndpointId) -> Result<()> {
        self.issue.may_go_to_peer(profile, peer)
    }
}

/// Who can read the repository of an issue, as it was read with the issue, and any other place
/// now.
struct AsRead<'a> {
    profile: &'a Profile,
    cli: &'a Cli,
    read: &'a IssueRead,
}

#[async_trait]
impl Visibility for AsRead<'_> {
    async fn place(&self, place: &Place) -> Result<Readers> {
        if place.holds(&self.read.issue.repo) {
            return self.read.readers.with_context(|| {
                format!("GitHub didn't say who can read {}", self.read.issue.repo)
            });
        }
        match place {
            Place::Github { host, repo } => {
                let repo = RepoRef {
                    host: host.clone(),
                    slug: repo.clone(),
                };
                let tracker = connect(self.profile, &repo, self.cli).await?;
                tracker
                    .visibility
                    .as_deref()
                    .and_then(Readers::of_github)
                    .with_context(|| format!("GitHub didn't say who can read {place}"))
            }
            Place::Boards { project, repo } => {
                boards::readers_of(self.profile, project, repo.as_ref()).await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::{peer, save_shop};
    use crate::tracker::testing::{
        connect as connect_repo, linked_profile, two_hosts_asked, two_hosts_gh, two_hosts_profile,
    };

    const CORP: &str = "corp.ghe.com/acme/app";
    const PUBLIC: &str = "github.com/acme/app";
    /// Each form of the issue's table (#4430).
    const TABLE: [&str; 4] = [
        "https://corp.ghe.com/acme/app/issues/497",
        "corp.ghe.com/acme/app#497",
        "acme/app#497",
        "#497",
    ];

    fn repo(name: &str) -> RepoRef {
        let (host, slug) = crate::plan::split_tracker_host(name);
        RepoRef {
            host: host.unwrap().into(),
            slug: slug.into(),
        }
    }

    /// The plan in project shop of `steps`, after its `header` lines.
    fn in_shop(header: &str, steps: &str) -> Plan {
        Plan::parse(&format!("project: shop\n{header}{steps}")).unwrap()
    }

    fn works(profile: &Profile, plan: &Plan) -> WorkRepos {
        work_repositories(profile, plan, &[], &SquadStore::default())
    }

    /// The issue the plan check takes a step's `issue=<form>` for in project shop, after
    /// checking the plan, else its error.
    fn checked(profile: &Profile, header: &str, form: &str) -> Result<String> {
        let plan = in_shop(header, &format!("fix @dev issue={form} Fix it"));
        let repos = works(profile, &plan);
        check_plan(profile, &plan, &repos)?;
        let issue = plan.steps[0].issue.as_ref().unwrap();
        let found = IssueResolver::for_steps(profile, &plan, &repos)?.resolve(issue)?;
        Ok(found.to_string())
    }

    fn error(result: Result<String>) -> String {
        format!("{:#}", result.unwrap_err())
    }

    /// Issue 497 of repository `name`, read through `gh`.
    async fn read(profile: &Profile, gh: &Cli, name: &str) -> IssueRead {
        let issue = ResolvedIssue {
            repo: repo(name),
            number: 497,
        };
        issue.read(profile, gh).await.unwrap()
    }

    #[tokio::test]
    async fn each_form_of_an_issue_in_a_project_is_the_projects_in_the_plan_check() {
        let dir = tempfile::tempdir().unwrap();
        // The profile's own tracker is github.com/acme/app, which has an issue 497 too.
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &[CORP], None);
        let hosted = TABLE[1];
        for form in TABLE {
            assert_eq!(checked(&profile, "", form).unwrap(), hosted, "{form}");
            // The check knows the forms of one issue as one, for steps and for the run's own. Two
            // that name their host already show it as the plan is read.
            let message = match Plan::parse(&format!(
                "project: shop\none @dev issue={form} Do it\ntwo @dev issue={hosted} Do that"
            )) {
                Ok(plan) => {
                    let problem = check(&profile, &plan, &works(&profile, &plan)).await;
                    let problem = problem.unwrap();
                    assert!(problem.error);
                    problem.message
                }
                Err(err) => format!("{err:#}"),
            };
            assert!(message.contains("both work on issue"), "{form}: {message}");
            for (run, step) in [(form, hosted), (hosted, form)] {
                let text = format!("project: shop\ntrack: {run}\na @dev issue={step} Do it");
                let err = Plan::parse(&text)
                    .and_then(|own| check_plan(&profile, &own, &works(&profile, &own)))
                    .unwrap_err();
                let err = format!("{err:#}");
                assert!(err.contains("the run's own issue"), "{run}, {step}: {err}");
            }
        }

        // A form that names its host means it, whatever the project has.
        save_shop(&profile, &[PUBLIC], None);
        for (form, name) in TABLE.iter().zip([CORP, CORP, PUBLIC, PUBLIC]) {
            let found = checked(&profile, "track: off\n", form).unwrap();
            assert_eq!(found, format!("{name}#497"), "{form}");
        }
        // The same name and number on two hosts are two issues.
        let both = in_shop(
            "track: off\n",
            "one @dev issue=acme/app#497 Do it\ntwo @dev issue=corp.ghe.com/acme/app#497 Do that",
        );
        check_plan(&profile, &both, &works(&profile, &both)).unwrap();
        // A run on github.com can't have another host's issue as a sub-issue.
        let text = error(checked(&profile, "", hosted));
        assert!(
            text.contains("but the run is tracked in github.com/acme/app"),
            "{text}"
        );
    }

    #[test]
    fn a_bare_number_in_a_project_is_its_trackers_else_its_only_repositorys_else_asked() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        for name in ["tasks", "web", "other"] {
            let name = format!("corp.ghe.com/acme/{name}");
            connect_repo(&profile, repo(&name), "alice_corp");
        }
        let bare = |header: &str| checked(&profile, header, "#497");
        let outside = "tracker: corp.ghe.com/acme/other\n";
        let two = [CORP, "corp.ghe.com/acme/web"];

        save_shop(&profile, &two, Some("corp.ghe.com/acme/tasks"));
        for header in ["", outside] {
            assert_eq!(bare(header).unwrap(), "corp.ghe.com/acme/tasks#497");
        }
        // The plan's tracker: only says which of the project's repositories it is.
        assert_eq!(
            bare("tracker: corp.ghe.com/acme/web\n").unwrap(),
            "corp.ghe.com/acme/web#497"
        );
        // The issue the run works on says where the run is tracked, not where #497 is.
        let on_app = "track: corp.ghe.com/acme/app#12\n";
        assert_eq!(bare(on_app).unwrap(), "corp.ghe.com/acme/tasks#497");

        save_shop(&profile, &[CORP], None);
        for header in ["", outside] {
            assert_eq!(bare(header).unwrap(), "corp.ghe.com/acme/app#497");
        }

        save_shop(&profile, &two, None);
        for header in ["", outside, on_app, "track: off\n"] {
            let text = error(bare(header));
            assert!(
                text.ends_with(
                    "#497 could be in any repository of project shop, which names no tracker: \
                     write which issue you mean, corp.ghe.com/acme/app#497 or \
                     corp.ghe.com/acme/web#497"
                ),
                "{header:?}: {text}"
            );
        }
        // The run's own issue is asked for too, not looked up in the profile's tracker.
        let own = in_shop("track: #497\n", "fix @dev Fix it");
        let err = check_plan(&profile, &own, &works(&profile, &own)).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("corp.ghe.com/acme/web#497"), "{text}");
    }

    /// Fix main first and the backlog take a plan's issues where its run does: github.com's
    /// issue of the same name and number isn't one a plan on corp.ghe.com works on.
    #[test]
    fn a_live_plans_issues_are_on_their_own_host_and_fix_main_first_takes_only_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &[CORP], None);
        let squads = SquadStore::default();
        let named = |plan: &Plan| -> Vec<String> {
            let issues = issues_of_plan(&profile, plan, &[], &squads);
            issues.iter().map(ToString::to_string).collect()
        };
        let own = |plan: &Plan| crate::fix_main::live_issues(&profile, plan, &[], &squads);
        let tracked =
            |plan: &Plan| crate::fix_main::hold::tracked(&profile, plan, &works(&profile, plan));
        for form in TABLE {
            let run = in_shop(&format!("track: {form}\n"), "fix @dev Fix it");
            let step = in_shop("", &format!("fix @dev issue={form} Fix it"));
            for plan in [&run, &step] {
                assert_eq!(named(plan), [TABLE[1]], "{form}");
                assert!(own(plan).is_empty(), "{form}");
            }
            assert_eq!(tracked(&run), None, "{form}");
        }
        // Without the project, the forms with no host are the profile's own.
        for form in &TABLE[2..] {
            let run = Plan::parse(&format!("track: {form}\nfix @dev Fix it")).unwrap();
            assert_eq!(named(&run), [format!("{PUBLIC}#497")], "{form}");
            assert_eq!(own(&run), [("acme/app".to_owned(), 497)], "{form}");
            assert_eq!(tracked(&run).as_deref(), Some("acme/app#497"), "{form}");
        }
    }

    #[test]
    fn a_saved_runs_issues_are_on_the_host_its_record_says() {
        let at = |name: &str, number: u64| IssueRef {
            number,
            url: format!("https://{name}/issues/{number}"),
        };
        let saved = |plan: &Plan, run: Option<&TrackedRun>| -> Option<Vec<String>> {
            let issues = saved_issues(plan, run)?.into_iter();
            let named = |(host, repo, number): SavedIssue| {
                format!("{}/{repo}#{number}", host.unwrap_or_default())
            };
            Some(issues.map(named).collect())
        };
        let own = in_shop("track: #497\n", "fix @dev Fix it");
        let step = in_shop("", "fix @dev issue=acme/app#497 Fix it");
        for name in [CORP, PUBLIC] {
            let on_it = TrackedRun {
                repo: Some("acme/app".into()),
                issue: Some(at(name, 497)),
                ..Default::default()
            };
            assert_eq!(
                saved(&own, Some(&on_it)).unwrap(),
                [format!("{name}#497")],
                "the run's own"
            );
            let with_it = TrackedRun {
                issue: Some(at(name, 12)),
                steps: BTreeMap::from([("fix".to_owned(), at(name, 497))]),
                ..on_it
            };
            assert_eq!(
                saved(&step, Some(&with_it)).unwrap(),
                [format!("{name}#497")],
                "a step's, and not the one the run filed for itself"
            );
        }
        // An untracked run's record doesn't say where its project has them: the profile does.
        assert_eq!(saved(&own, None), None);
        assert_eq!(saved(&step, None), None);
    }

    #[test]
    fn a_name_the_project_has_on_two_hosts_is_asked_and_one_outside_it_means_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &[CORP, PUBLIC], Some(PUBLIC));
        let text = error(checked(&profile, "", "ACME/App#497"));
        assert!(
            text.ends_with(
                "write which issue you mean, corp.ghe.com/acme/app#497 or github.com/acme/app#497"
            ),
            "{text}"
        );

        // A repository the project names without a host is where a connected folder says it is.
        save_shop(&profile, &["acme/app"], None);
        let store = crate::project::ProjectStore::load(&profile.projects_path()).unwrap();
        let shop = store.find("shop").unwrap();
        for name in [CORP, PUBLIC] {
            let dev = peer("dev", &[("app", name)]);
            let resolver = IssueResolver::new(&profile, Some(shop), &[dev]).unwrap();
            for form in ["#497", "ACME/App#497"] {
                let found = resolver.resolve_text(form).unwrap();
                assert!(found.same(&ResolvedIssue {
                    repo: repo(name),
                    number: 497,
                }));
            }
        }

        // One outside the project is on the run's host, and without a project a bare number is
        // in the profile's tracker.
        save_shop(&profile, &[CORP], None);
        assert_eq!(
            checked(&profile, "", "acme/elsewhere#3").unwrap(),
            "corp.ghe.com/acme/elsewhere#3"
        );
        let linked = IssueResolver::new(&profile, None, &[]).unwrap();
        for (form, expected) in [
            ("#497", "github.com/acme/app#497"),
            ("acme/elsewhere#3", "github.com/acme/elsewhere#3"),
        ] {
            assert_eq!(linked.resolve_text(form).unwrap().to_string(), expected);
        }
    }

    #[test]
    fn a_drafts_repository_is_on_the_profiles_host_and_a_runs_on_its_trackers() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        let mut config = TrackerConfig::load(&profile.tracker_path())
            .unwrap()
            .unwrap();
        config.host = "corp.ghe.com".into();
        config.save(&profile.tracker_path()).unwrap();

        let draft = IssueResolver::new(&profile, None, &[]).unwrap();
        for (form, expected) in [("acme/app#497", PUBLIC), ("#497", CORP)] {
            assert_eq!(
                draft.resolve_text(form).unwrap().to_string(),
                format!("{expected}#497")
            );
        }
        // The plan drafted for it names it so that a run reads the same one.
        let public = draft.resolve_text("acme/app#497").unwrap();
        assert_eq!(draft.name(&public).to_string(), format!("{PUBLIC}#497"));

        let plan = Plan::parse("work @dev:app issue=acme/app#497 Fix it").unwrap();
        let repos = works(&profile, &plan);
        let steps = IssueResolver::for_steps(&profile, &plan, &repos).unwrap();
        assert_eq!(
            steps.resolve_text("acme/app#497").unwrap().to_string(),
            format!("{CORP}#497")
        );
    }

    /// A run's own issue named without a host is where the run is tracked, on the profile's host,
    /// though the linked tracker is on another: the plan check refuses it as a step's.
    #[test]
    fn a_runs_own_issue_is_where_the_run_is_tracked_wherever_the_linked_tracker_is() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        let mut config = TrackerConfig::load(&profile.tracker_path())
            .unwrap()
            .unwrap();
        config.host = "corp.ghe.com".into();
        config.save(&profile.tracker_path()).unwrap();
        for (header, expected) in [
            ("track: acme/app#497", PUBLIC),
            ("track: #497", CORP),
            ("tracker: corp.ghe.com/acme/app\ntrack: acme/app#497", CORP),
        ] {
            let on_step = |number: u64| {
                let step = format!("work @dev:app issue={expected}#{number} Fix it");
                let plan = Plan::parse(&format!("{header}\n{step}"))?;
                check_plan(&profile, &plan, &works(&profile, &plan))
            };
            let plan = Plan::parse(&format!("{header}\nwork @dev:app Fix it")).unwrap();
            let repos = works(&profile, &plan);
            let run = IssueResolver::for_run_issue(&profile, &plan, &repos).unwrap();
            let found = run.resolve(plan.run_issue().unwrap()).unwrap();
            assert_eq!(found.to_string(), format!("{expected}#497"), "{header}");
            let tracker = run_tracker(&profile, &plan, &repos).unwrap().unwrap();
            assert!(same_repo(&found.repo, &tracker), "{header}: {tracker}");
            let err = format!("{:#}", on_step(497).unwrap_err());
            assert!(err.contains("the run's own issue"), "{header}: {err}");
            on_step(498).unwrap();
        }
    }

    #[test]
    fn a_draft_and_a_plan_of_a_project_place_a_repository_outside_it_on_the_same_host() {
        let dir = tempfile::tempdir().unwrap();
        let profile = two_hosts_profile(dir.path());
        let shop = |repos: &[&str], tracker: Option<&str>| {
            save_shop(&profile, repos, tracker);
            let store = crate::project::ProjectStore::load(&profile.projects_path()).unwrap();
            store.find("shop").unwrap().clone()
        };
        let form = "acme/lib#3";
        // The profile's own tracker is on github.com all along.
        for (repo, tracker, host) in [
            (CORP, None, "corp.ghe.com"),
            (CORP, Some(PUBLIC), "github.com"),
            (PUBLIC, Some("corp.ghe.com/acme/plans"), "corp.ghe.com"),
            (PUBLIC, None, "github.com"),
        ] {
            let project = shop(&[repo], tracker);
            let draft = IssueResolver::new(&profile, Some(&project), &[]).unwrap();
            let found = draft.resolve_text(form).unwrap();
            assert_eq!(found.to_string(), format!("{host}/{form}"), "{tracker:?}");
            assert_eq!(checked(&profile, "", form).unwrap(), found.to_string());
            // The plan drafted for it names it so that its run reads the same one.
            let named = draft.name(&found).to_string();
            let plan = in_shop("", &format!("fix @dev issue={named} Fix it"));
            let steps = IssueResolver::for_steps(&profile, &plan, &works(&profile, &plan)).unwrap();
            let read = steps.place(plan.steps[0].issue.as_ref().unwrap()).unwrap();
            assert!(read.same(&found), "{named}");
        }

        // Which host its plans are tracked on isn't known: it is asked, never guessed.
        let project = shop(&["acme/app"], None);
        let peers = [
            peer("dev", &[("app", CORP)]),
            peer("ops", &[("app", PUBLIC)]),
        ];
        let draft = IssueResolver::new(&profile, Some(&project), &peers).unwrap();
        let text = error(draft.resolve_text(form).map(|issue| issue.to_string()));
        assert!(text.contains("write host/acme/lib#3"), "{text}");
        let whole = draft.resolve_text("corp.ghe.com/acme/app#497").unwrap();
        assert_eq!(whole.to_string(), format!("{CORP}#497"));
    }

    #[tokio::test]
    async fn an_issue_and_its_comments_are_read_on_its_own_host_with_the_account_connected_there() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        save_shop(&profile, &[CORP], None);
        let store = crate::project::ProjectStore::load(&profile.projects_path()).unwrap();
        let shop = store.find("shop").unwrap();
        let resolver = IssueResolver::new(&profile, Some(shop), &[]).unwrap();
        let asked_only = |host: &str, token: &str| {
            let asked = two_hosts_asked(dir.path());
            assert!(!asked.is_empty());
            for call in asked {
                assert_eq!(call, (host.to_owned(), token.to_owned()));
            }
        };
        for form in TABLE {
            let issue = resolver.resolve_text(form).unwrap();
            let read = issue.read(&profile, &gh).await.unwrap();
            assert_eq!(read.title, "Rotate the corp signing keys", "{form}");
            assert_eq!(read.url, TABLE[0]);
            assert!(read.text.contains("The keys are a year old."), "{form}");
            assert!(read.comments.contains("The corp.ghe.com comment."));
            assert!(read.private());
        }
        asked_only("corp.ghe.com", "corp-token");

        std::fs::remove_file(dir.path().join("gh.log")).unwrap();
        let issue = resolver.resolve_text("github.com/acme/app#497").unwrap();
        let read = issue.read(&profile, &gh).await.unwrap();
        assert_eq!(read.title, "Cache the public pages");
        assert!(read.comments.contains("The github.com comment."));
        assert!(!read.private());
        asked_only("github.com", "gh-token");
    }

    #[tokio::test]
    async fn a_repository_with_no_account_says_to_connect_it_and_its_host_gets_no_request() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = linked_profile(dir.path());
        save_shop(&profile, &[CORP], None);
        for form in TABLE {
            let text = error(checked(&profile, "", form));
            assert!(
                text.contains("corp.ghe.com/acme/app has no account on corp.ghe.com: connect it"),
                "{form}: {text}"
            );
        }
        let issue = ResolvedIssue {
            repo: repo(CORP),
            number: 497,
        };
        let err = issue.read(&profile, &gh).await.unwrap_err();
        assert!(format!("{err:#}").contains("connect it"), "{err:#}");
        assert!(
            !dir.path().join("gh.log").exists(),
            "gh was asked for nothing, not even a token"
        );
    }

    #[tokio::test]
    async fn a_private_or_unreadable_repositorys_text_never_goes_to_a_public_tracker() {
        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        let app_is = |visibility: &Value| {
            let issues = json!({ "497": { "title": "Cache the pages" } });
            let hosts = json!({
                "github.com": {
                    "accounts": { "alice": "gh-token" },
                    "repos": {
                        "acme/app": { "visibility": visibility, "issues": issues },
                        "acme/public": { "visibility": "PUBLIC", "issues": {} },
                        "acme/private": { "visibility": "PRIVATE", "issues": {} },
                    },
                },
                "corp.ghe.com": {
                    "accounts": { "alice_corp": "corp-token" },
                    "repos": { "acme/app": { "visibility": "PRIVATE", "issues": issues } },
                },
            });
            std::fs::write(dir.path().join("hosts.json"), hosts.to_string()).unwrap();
        };
        let tracker = |name: &str| TrackerRef::parse(name, "github.com").unwrap();
        let goes = async |read: &IssueRead, name: &str| {
            let to = tracker(name);
            let allowed = read.may_go_to_tracker(&profile, &to, &gh).await;
            allowed.map_err(|err| format!("{err:#}"))
        };

        for (visibility, refused) in [
            (json!("PUBLIC"), None),
            (
                json!("PRIVATE"),
                Some("github.com/acme/app is private, but"),
            ),
            (Value::Null, Some("github.com/acme/app counts as private")),
        ] {
            app_is(&visibility);
            let app = read(&profile, &gh, PUBLIC).await;
            assert_eq!(app.private(), refused.is_some(), "{visibility}");
            goes(&app, PUBLIC).await.unwrap();
            goes(&app, "github.com/acme/private").await.unwrap();
            let public = goes(&app, "github.com/acme/public").await;
            match refused {
                None => public.unwrap(),
                Some(why) => {
                    let err = public.unwrap_err();
                    assert!(err.contains(why), "{visibility}: {err}");
                }
            }
        }

        // Another host's tracker gets it only where the owner mapped its repository, and then by
        // the same rule.
        let corp = read(&profile, &gh, CORP).await;
        let err = goes(&corp, "github.com/acme/private").await.unwrap_err();
        assert!(err.contains("its text stays on its host"), "{err}");
        for (name, allowed) in [
            ("github.com/acme/private", true),
            ("github.com/acme/public", false),
        ] {
            RepoTrackers::update(&profile, |trackers| {
                trackers.map(repo(CORP), tracker(name), None);
                Ok(())
            })
            .unwrap();
            assert_eq!(goes(&corp, name).await.is_ok(), allowed, "{name}");
        }
    }

    #[tokio::test]
    async fn a_work_repositorys_text_goes_only_to_members_on_managed_machines() {
        use crate::device::{DeviceFact, Facts, Management, Source};

        let dir = tempfile::tempdir().unwrap();
        let gh = two_hosts_gh(dir.path());
        let profile = two_hosts_profile(dir.path());
        let member = |name: &str, management: Management| {
            let id = iroh::SecretKey::generate().public();
            profile
                .update_trust(|trust| {
                    let entry = json!({ "name": name, "id": id });
                    trust.peers.push(serde_json::from_value(entry)?);
                    let facts = Facts {
                        device: Some(DeviceFact {
                            management,
                            source: Source::Found,
                        }),
                        devbox: None,
                    };
                    trust.remember_device(&id, facts);
                    Ok(())
                })
                .unwrap();
            id
        };
        let devbox = member("devbox", Management::Managed);
        let laptop = member("laptop", Management::Personal);
        let stranger = iroh::SecretKey::generate().public();
        let corp = read(&profile, &gh, CORP).await;
        corp.may_go_to_peer(&profile, &devbox).unwrap();
        for (peer, machine) in [
            (laptop, "a personal machine"),
            (stranger, "a machine not known to be managed"),
        ] {
            let err = corp.may_go_to_peer(&profile, &peer).unwrap_err();
            let err = err.to_string();
            assert!(
                err.contains(machine) && err.contains(WORK_REPOS_STAY),
                "{err}"
            );
        }
        let personal = read(&profile, &gh, PUBLIC).await;
        personal.may_go_to_peer(&profile, &laptop).unwrap();
    }
}
