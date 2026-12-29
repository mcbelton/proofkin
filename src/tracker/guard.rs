//! The privacy guard (#2197): a run is never tracked where more people can read it than can
//! read each repository it works in, nor on another host than a repository's unless the owner
//! mapped that repository to the tracker (`proofkin tracker link <tracker> --repo <repository>`,
//! see [`super::mapping`]). A plan's `tracker:`, `project:` or `track:` maps nothing.
//!
//! Who can read is the visibility of the tracker's repository on GitHub, or of its project in
//! Azure DevOps, and of each repository: public is read by more people than internal, internal
//! by more than private. It holds for every plan kind, and for all a run writes: its issue, its
//! step issues and their comments, its plan record, and the issues its plan names for its steps.
//! So do the issues filed about a run once it ended, such as its performance fixes: they go
//! where it is tracked, and the guard reads who can read again first (see [`at_filing`]).
//! The repositories of those named issues, and of the run's own (`track:`), count as ones the run
//! works in: a run is never tracked, nor writes to another issue, where more people can read it
//! than can read one of them (#4430).
//! The plan check says each problem as an error with its fixes (see [`problems`]), and the guard
//! reads both visibilities again when a run starts, resumes a stopped run, or goes on after a
//! restart (then for the step issues it kept too, see [`at_resume`]): a run it refuses then
//! doesn't run (see [`refused`]). The profile's tracker link has
//! no exception. A run that works in no repository keeps the plan check's warning about a task's
//! public issues (see [`Destination::warning`]). Mapping a repository to a tracker more people
//! can read than it is refused too, from the command line and from Settings (see [`at_link`]).
//!
//! The repository a folder is in is the one the members that hold it report, or, when none of
//! them is online, the one the profile recorded for it (see [`work_repositories`]). A run some of
//! whose folders are in repositories still unknown is tracked only in a private tracker: anywhere
//! else it goes on untracked, and the plan check says so as an error, with `track: off`.

use super::mapping::{Mapped, boards_repo};
use super::*;
use crate::repo_account::{AzureRepo, RepoHost, RepoRef};

/// Who can read a repository or a tracker, from the fewest people to the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Readers {
    Private,
    Internal,
    Public,
}

impl Readers {
    /// From GitHub's visibility of a repository: `private`, `internal` or `public`.
    pub(super) fn of_github(visibility: &str) -> Option<Self> {
        match visibility.to_ascii_lowercase().as_str() {
            "private" => Some(Self::Private),
            "internal" => Some(Self::Internal),
            "public" => Some(Self::Public),
            _ => None,
        }
    }

    /// From Azure DevOps' visibility of a project: `private`, `organization` (everyone in the
    /// organization's enterprise: internal) or `public`.
    pub(super) fn of_azure(visibility: &str) -> Option<Self> {
        match visibility.to_ascii_lowercase().as_str() {
            "private" => Some(Self::Private),
            "organization" | "internal" => Some(Self::Internal),
            "public" => Some(Self::Public),
            _ => None,
        }
    }

    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Internal => "internal",
            Self::Public => "public",
        }
    }
}

/// Where a run is tracked, or would be: a GitHub repository's issues on its host, or an Azure
/// DevOps project's Azure Boards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Place {
    Github {
        host: String,
        repo: String,
    },
    Boards {
        project: BoardsProject,
        /// The repository whose own tracker it is, if it is one's: its account reads who can
        /// read it.
        repo: Option<RepoRef>,
    },
}

impl Place {
    pub(super) fn of_config(config: &TrackerConfig) -> Self {
        Self::Github {
            host: config.host.to_ascii_lowercase(),
            repo: config.repo.clone(),
        }
    }

    /// Where `repo`'s own runs are tracked: its own issues, or for a repository on Azure Repos,
    /// its project's Azure Boards. The same people read both.
    fn own(repo: &RepoRef) -> Result<Self> {
        Ok(match repo.host_kind() {
            RepoHost::Github => Self::Github {
                host: repo.host.to_ascii_lowercase(),
                repo: repo.slug.clone(),
            },
            RepoHost::AzureRepos => {
                let azure = AzureRepo::of_linked(&repo.host, &repo.slug)?;
                Self::Boards {
                    project: BoardsProject {
                        organization: azure.organization,
                        project: azure.project,
                    },
                    repo: Some(repo.clone()),
                }
            }
        })
    }

    /// Whether it is `other`, whatever their case.
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Github { host, repo }, Self::Github { host: h, repo: r }) => {
                host.eq_ignore_ascii_case(h) && repo.eq_ignore_ascii_case(r)
            }
            (Self::Boards { project, .. }, Self::Boards { project: p, .. }) => project.same(p),
            _ => false,
        }
    }

    /// Whether it is `repo`'s own (see [`Place::own`]).
    pub(super) fn holds(&self, repo: &RepoRef) -> bool {
        Self::own(repo).is_ok_and(|own| self.same(&own))
    }

    /// Whether it is on `repo`'s host.
    pub(super) fn on_host_of(&self, repo: &RepoRef) -> bool {
        match self {
            Self::Github { host, .. } => {
                repo.host_kind() == RepoHost::Github && host.eq_ignore_ascii_case(&repo.host)
            }
            Self::Boards { .. } => repo.host_kind() == RepoHost::AzureRepos,
        }
    }

    /// Whether mapping `mapped` names it.
    fn is(&self, mapped: &Mapped) -> bool {
        match (self, mapped) {
            (
                Self::Github { host, repo },
                Mapped::Github {
                    host: h, repo: r, ..
                },
            ) => host.eq_ignore_ascii_case(h) && repo.eq_ignore_ascii_case(r),
            (Self::Boards { project, .. }, Mapped::Boards { project: p, .. }) => project.same(p),
            _ => false,
        }
    }

    /// It as a tracker is named.
    fn into_tracker(self) -> TrackerRef {
        match self {
            Self::Github { host, repo } => TrackerRef::Github { host, repo },
            Self::Boards { project, .. } => TrackerRef::Boards {
                project: project.to_string(),
            },
        }
    }

    fn host(&self) -> &str {
        match self {
            Self::Github { host, .. } => host,
            Self::Boards { .. } => crate::repo_account::AZURE_HOST,
        }
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Github { host, repo } => write!(f, "{host}/{repo}"),
            Self::Boards { project, .. } => write!(f, "{project}"),
        }
    }
}

/// Reads who can read trackers and repositories.
#[async_trait]
pub(super) trait Visibility: Send + Sync {
    async fn place(&self, place: &Place) -> Result<Readers>;

    async fn repo(&self, repo: &RepoRef) -> Result<Readers> {
        self.place(&Place::own(repo)?).await
    }
}

/// Reads them now on GitHub and Azure DevOps, with the accounts `profile` reaches each with.
pub(super) struct Live<'a>(pub(super) &'a Profile);

#[async_trait]
impl Visibility for Live<'_> {
    async fn place(&self, place: &Place) -> Result<Readers> {
        match place {
            Place::Github { host, repo } => {
                let (_, config) = Slot::for_repo(self.0, repo, host, Slot::Main)?;
                let api = config.api(self.0).await?;
                let data = repository(api.as_ref(), &config).await?;
                visibility(&data["repository"])
                    .as_deref()
                    .and_then(Readers::of_github)
                    .with_context(|| format!("GitHub didn't say who can read {place}"))
            }
            Place::Boards { project, repo } => {
                boards::readers_of(self.0, project, repo.as_ref()).await
            }
        }
    }
}

/// Why the privacy guard refuses to track a run: what is wrong, and the plan's fixes. A run it
/// refuses as it starts or resumes doesn't run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyRefusal {
    pub code: &'static str,
    pub message: String,
    pub fixes: Vec<Fix>,
}

impl std::fmt::Display for PrivacyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PrivacyRefusal {}

impl PrivacyRefusal {
    fn problem(self) -> Problem {
        Problem {
            step: None,
            claim: None,
            code: Some(self.code),
            error: true,
            info: false,
            details: Vec::new(),
            message: self.message,
            fixes: self.fixes,
        }
    }
}

/// Who cancels a run the privacy guard refused as it started or resumed, as its steps say it.
pub const REFUSED_BY: &str = "the tracker's privacy guard";

/// The privacy guard's refusal in `err`, from [`start`], [`resume`] or [`take_up`], if it is
/// one: the run it is about doesn't run (its callers cancel it by [`REFUSED_BY`]), where any
/// other error only leaves it untracked.
pub fn refused(err: &anyhow::Error) -> Option<&PrivacyRefusal> {
    err.downcast_ref::<PrivacyRefusal>()
}

/// What `seen` found tracking a run in a place would do.
enum Unsafe {
    Refused(PrivacyRefusal),
    /// Who can read the tracker couldn't be read: the run isn't tracked there.
    Unknown(anyhow::Error),
    /// The repositories of some of the run's folders are unknown (see [`WorkRepos::unknown`]),
    /// and these readers, not only a private repository's, can read the tracker: the run isn't
    /// tracked there.
    Unresolved(Readers),
}

/// The plan check's code for a run that isn't tracked as the repositories of some of its
/// folders are unknown.
pub(crate) const UNRESOLVED: &str = "tracker_repo_unknown";

/// `repo` as `proofkin tracker link --repo` takes it.
fn repo_arg(repo: &RepoRef) -> String {
    match repo.host_kind() {
        RepoHost::AzureRepos => AzureRepo::of_linked(&repo.host, &repo.slug)
            .map_or_else(|_| repo.to_string(), |azure| azure.web_url()),
        RepoHost::Github => repo.to_string(),
    }
}

/// The plan's fix that adds `track: off`.
fn dont_track() -> Vec<Fix> {
    vec![Fix {
        label: "Don't track this run".to_owned(),
        edits: vec![Edit::SetHeader {
            header: "track",
            value: Some("off".to_owned()),
        }],
    }]
}

/// The ways out, as sentences say them and as the plan's fix.
fn refusal(code: &'static str, problem: String, repo: &RepoRef) -> PrivacyRefusal {
    let arg = repo_arg(repo);
    PrivacyRefusal {
        code,
        message: format!(
            "{problem}. Track it in its own issues (proofkin tracker link own --repo {arg}), map \
             it to a tracker (proofkin tracker link <tracker> --repo {arg}), or add track: off"
        ),
        fixes: dont_track(),
    }
}

/// Why a run isn't tracked in `place`, which `readers` can read, when the repositories of its
/// folders `unknown` are unknown, and the ways out.
fn unresolved(unknown: &[String], place: &Place, readers: Readers) -> String {
    let named = unknown
        .iter()
        .map(|folder| format!("'{folder}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let (which, them, folders) = match unknown {
        [_] => (
            format!("the repository of folder {named} is"),
            "it",
            "the folder",
        ),
        _ => (
            format!("the repositories of folders {named} are"),
            "them",
            "the folders",
        ),
    };
    format!(
        "{which} unknown: no member that holds {them} is online, and the profile has no record \
         of {them}. This run would be tracked in {place}, which is {}, so it isn't tracked \
         there. Bring a member that holds {folders} online, or add track: off",
        readers.word()
    )
}

/// Whether the owner mapped `repo` to `place`.
pub(super) fn mapped_to(profile: &Profile, repo: &RepoRef, place: &Place) -> bool {
    matches!(super::mapping::of_repo(profile, repo), Ok(Some(mapped)) if place.is(&mapped))
}

/// Why a run whose `step` (none: the run itself) works on `issue` isn't tracked in `place`, as
/// `exposed` says, and the ways out: its steps read the issue, and what they answer goes there.
fn issue_refusal(
    step: Option<&str>,
    issue: &ResolvedIssue,
    place: &Place,
    exposed: Exposed,
) -> PrivacyRefusal {
    let repo = &issue.repo;
    let (who, run) = match step {
        Some(step) => (format!("step {step}"), "this run"),
        None => ("this run".to_owned(), "it"),
    };
    let problem = match exposed {
        Exposed::More { readers, tracker } => format!(
            "{who} works on {issue}, whose repository is {}, but {run} would write to \
             issues in {place}, which is {}: more people could read of the issue there than can \
             read its repository",
            readers.word(),
            tracker.word()
        ),
        Exposed::Unread { error, tracker } => format!(
            "{who} works on {issue}, but couldn't check who can read {repo} ({error:#}), \
             and {run} would write to issues in {place}, which is {}",
            tracker.word()
        ),
    };
    PrivacyRefusal {
        code: "tracker_readers",
        message: format!(
            "{problem}. Track the run in {repo} (tracker: {repo}) with only issues of that \
             repository, or add track: off"
        ),
        fixes: dont_track(),
    }
}

/// Checks tracking a run that works in `repos`, on `issues` (see [`issues_worked_on`]), in
/// `place`, as `seen` reads who can read them. A run some of whose folders' repositories are
/// unknown is tracked only in a private place.
async fn check_place(
    profile: &Profile,
    place: &Place,
    repos: &WorkRepos,
    issues: &[(Option<&str>, ResolvedIssue)],
    seen: &dyn Visibility,
) -> Result<(), Unsafe> {
    for repo in &repos.known {
        if !place.on_host_of(repo) && !mapped_to(profile, repo, place) {
            let problem = format!(
                "{repo} is on {}, but this run would be tracked in {place} on {}, which the \
                 repository isn't mapped to",
                repo.host,
                place.host()
            );
            return Err(Unsafe::Refused(refusal("tracker_host", problem, repo)));
        }
    }
    if let Some((repo, exposed)) = exposed(place, &repos.known, seen)
        .await
        .map_err(Unsafe::Unknown)?
    {
        let problem = match exposed {
            Exposed::More { readers, tracker } => format!(
                "{repo} is {}, but this run would be tracked in {place}, which is {}: more \
                 people could read the run there than can read the repository",
                readers.word(),
                tracker.word()
            ),
            Exposed::Unread { error, tracker } => format!(
                "couldn't check who can read {repo} ({error:#}), and this run would be tracked \
                 in {place}, which is {}",
                tracker.word()
            ),
        };
        return Err(Unsafe::Refused(refusal("tracker_readers", problem, repo)));
    }
    let of_issues: Vec<RepoRef> = issues.iter().map(|(_, issue)| issue.repo.clone()).collect();
    if let Some((repo, exposed)) = exposed(place, &of_issues, seen)
        .await
        .map_err(Unsafe::Unknown)?
        && let Some((step, issue)) = issues.iter().find(|(_, issue)| issue.repo == *repo)
    {
        return Err(Unsafe::Refused(issue_refusal(*step, issue, place, exposed)));
    }
    if repos.unknown.is_empty() {
        return Ok(());
    }
    match seen.place(place).await.map_err(Unsafe::Unknown)? {
        Readers::Private => Ok(()),
        readers => Err(Unsafe::Unresolved(readers)),
    }
}

/// Why runs in a repository can't be tracked in a place, by who can read them.
pub(super) enum Exposed {
    /// More people can read the place than can read the repository.
    More { readers: Readers, tracker: Readers },
    /// Who can read the repository couldn't be read, and the place isn't private.
    Unread {
        error: anyhow::Error,
        tracker: Readers,
    },
}

/// The first of `repos` that more people could read runs about in `place` than can read it, as
/// `seen` reads them, and why; an error when who can read `place` couldn't be read. A place that
/// is a repository's own is read by its own readers.
pub(super) async fn exposed<'r>(
    place: &Place,
    repos: &'r [RepoRef],
    seen: &dyn Visibility,
) -> Result<Option<(&'r RepoRef, Exposed)>> {
    let others: Vec<&RepoRef> = repos.iter().filter(|repo| !place.holds(repo)).collect();
    if others.is_empty() {
        return Ok(None);
    }
    let tracker = seen.place(place).await?;
    if tracker == Readers::Private {
        return Ok(None);
    }
    for repo in others {
        match seen.repo(repo).await {
            Ok(readers) if readers >= tracker => {}
            Ok(readers) => return Ok(Some((repo, Exposed::More { readers, tracker }))),
            Err(error) => return Ok(Some((repo, Exposed::Unread { error, tracker }))),
        }
    }
    Ok(None)
}

/// Checks mapping `repo` to `tracker` (`proofkin tracker link <tracker> --repo`, and Settings'
/// Change): refused when more people can read the tracker than can read the repository, or when
/// who can read either couldn't be read. Its own issues, and off, need no check.
pub(super) async fn at_link(
    repo: &RepoRef,
    tracker: &TrackerRef,
    seen: &dyn Visibility,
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
    let exposed = exposed(&place, std::slice::from_ref(repo), seen)
        .await
        .with_context(|| {
            format!("couldn't check who can read {place}, so {repo} isn't mapped to it")
        })?;
    let arg = repo_arg(repo);
    match exposed.map(|(_, why)| why) {
        None => Ok(()),
        Some(Exposed::More { readers, tracker }) => bail!(
            "{repo} is {}, but {place} is {}: more people could read its runs there than can read \
             the repository. Map it to its own issues (proofkin tracker link own --repo {arg}), \
             to a tracker no more people can read, or to off",
            readers.word(),
            tracker.word()
        ),
        Some(Exposed::Unread { error, tracker }) => bail!(
            "couldn't check who can read {repo} ({error:#}), and {place} is {}, so {repo} isn't \
             mapped to it",
            tracker.word()
        ),
    }
}

/// The issues `plan`'s run, which works in `repos`, works on when it is tracked in `place` on
/// GitHub: its own (`track:`), which is in `place`, with no step, then each step's (`issue=`),
/// with the step (see [`IssuePlaces::step`]).
fn issues_worked_on<'p>(
    plan: &'p Plan,
    repos: &WorkRepos,
    place: &Place,
) -> Vec<(Option<&'p str>, ResolvedIssue)> {
    let Place::Github { host, repo } = place else {
        return Vec::new();
    };
    let tracker = RepoRef {
        host: host.clone(),
        slug: repo.clone(),
    };
    let issue = |step: &'p Step| {
        let issue = ResolvedIssue {
            repo: repos.issues.step(step, &tracker)?,
            number: step.issue.as_ref()?.number(),
        };
        Some((Some(step.id.as_str()), issue))
    };
    let own = plan.run_issue().map(|issue| {
        let (repo, number) = (tracker.clone(), issue.number());
        (None, ResolvedIssue { repo, number })
    });
    let steps = plan.steps.iter().filter_map(issue);
    own.into_iter().chain(steps).collect()
}

/// [`issues_worked_on`] when `plan`'s run goes on from the issues `tracked` kept, with those it
/// was given for its steps rather than made: it reads and updates them where they were, wherever
/// the plan's project has their references now. One on another host isn't updated.
fn issues_kept<'p>(
    plan: &'p Plan,
    repos: &WorkRepos,
    place: &Place,
    tracked: &'p TrackedRun,
) -> Vec<(Option<&'p str>, ResolvedIssue)> {
    let mut issues = issues_worked_on(plan, repos, place);
    let Place::Github { host, repo } = place else {
        return issues;
    };
    for (step, kept) in &tracked.steps {
        let (on, slug) = kept.location().unwrap_or((host, repo));
        let issue = ResolvedIssue {
            repo: RepoRef {
                host: on.to_ascii_lowercase(),
                slug: slug.to_owned(),
            },
            number: kept.number,
        };
        // The issues a run makes for its steps are in its tracker.
        let given = !place.holds(&issue.repo)
            || plan
                .steps
                .iter()
                .any(|s| s.id == *step && s.issue.is_some());
        if given
            && on.eq_ignore_ascii_case(host)
            && !issues.iter().any(|(_, known)| known.same(&issue))
        {
            issues.push((Some(step.as_str()), issue));
        }
    }
    issues
}

/// What a run tracked in `place` that works on `issues` writes to: `place`, and the repositories
/// of those issues.
fn written(issues: &[(Option<&str>, ResolvedIssue)], place: &Place) -> Vec<Place> {
    let mut places = vec![place.clone()];
    for (_, issue) in issues {
        let named = Place::Github {
            host: issue.repo.host.clone(),
            repo: issue.repo.slug.clone(),
        };
        if !places.iter().any(|p| p.same(&named)) {
            places.push(named);
        }
    }
    places
}

/// Where `plan`'s run, which works in `repos`, is tracked when it starts (see [`Slot::for_run`]
/// and [`boards::for_run`]); none when nothing tracks it.
pub(super) fn run_place(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<Place>> {
    if let Some(link) = boards::for_run(profile, plan, repos)? {
        return Ok(Some(Place::Boards {
            repo: boards_repo(profile, plan, repos, &link.project),
            project: link.project,
        }));
    }
    Ok(Slot::for_run(profile, plan, repos)?.map(|(_, config)| Place::of_config(&config)))
}

/// The trackers `plan`'s run, which works in `repos`, writes to: the one [`run_place`] says, then
/// each other repository of its steps' issues (see [`written`]). Empty when nothing tracks it.
pub(crate) fn trackers_written(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Vec<TrackerRef>> {
    let Some(place) = run_place(profile, plan, repos)? else {
        return Ok(Vec::new());
    };
    let places = written(&issues_worked_on(plan, repos, &place), &place);
    Ok(places.into_iter().map(Place::into_tracker).collect())
}

/// `repo`'s own tracker, which the people who read `repo` read (see [`Place::own`]): a pull
/// request opened in `repo` is read by them too.
pub(crate) fn own_tracker(repo: &RepoRef) -> Result<TrackerRef> {
    Place::own(repo).map(Place::into_tracker)
}

/// The tracker the plan check holds `plan`'s run to.
enum Checked {
    /// Where the run would be tracked.
    Tracked(Place),
    /// The linked tracker, which doesn't track the run: it works in a repository with no
    /// mapping of its own on another host. The check says how to track it.
    Untracked(Place),
}

/// The tracker the plan check holds `plan`'s run to (see [`Checked`]); none when nothing would
/// track it and no linked tracker is on another host. The linked tracker never tracks a project's
/// run, so one whose project's first repository is mapped to off is held to none.
fn checked_place(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Result<Option<Checked>> {
    if let Some(place) = run_place(profile, plan, repos)? {
        return Ok(Some(Checked::Tracked(place)));
    }
    let Some(work) = repos.one() else {
        return Ok(None);
    };
    if plan.track == Some(Track::Off)
        || plan.project.is_some()
        || super::mapping::of_repo(profile, &work)?.is_some()
    {
        return Ok(None);
    }
    for slot in Slot::defaults(plan.kind) {
        if let Some(link) = boards_link(profile, *slot)? {
            return Ok(Some(Checked::Untracked(Place::Boards {
                project: link.project,
                repo: None,
            })));
        }
        if let Some(config) = TrackerConfig::load(&slot.path(profile))? {
            return Ok(Some(Checked::Untracked(Place::of_config(&config))));
        }
    }
    Ok(None)
}

/// The plan check's error for a run in `repo`, on another host than the linked tracker `place`
/// and with no mapping of its own, which nothing tracks.
fn untracked(repo: &RepoRef, place: &Place) -> PrivacyRefusal {
    let problem = format!(
        "{repo} is on {}, and the profile's tracker {place} is on {}, which tracks only the \
         repositories on its host that have no tracker of their own: this run isn't tracked",
        repo.host,
        place.host()
    );
    refusal("tracker_host", problem, repo)
}

/// The plan check's errors for `plan`'s run, from the folders its steps work in (see
/// [`work_repositories`]): a tracker more people can read than one of its repositories, one on
/// another host than a repository's that the owner didn't map it to, or one that isn't private
/// when the repositories of some of its folders are unknown. For a run that works in no
/// repository, only those about the issues its steps work on.
pub async fn problems(
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<Problem> {
    let repos = work_repositories(profile, plan, peers, squads);
    problems_seen(profile, plan, repos.one().as_ref(), &repos, &Live(profile)).await
}

/// [`problems`] for a run in `work` (see [`WorkRepos::one`]) and `repos`, as `seen` reads who
/// can read them. A tracker whose readers can't be read now says nothing: the run's tracking
/// can't start there either, and says so.
pub(super) async fn problems_seen(
    profile: &Profile,
    plan: &Plan,
    work: Option<&RepoRef>,
    repos: &WorkRepos,
    seen: &dyn Visibility,
) -> Vec<Problem> {
    if (repos.none() && !plan.names_issues()) || plan.track == Some(Track::Off) {
        return Vec::new();
    }
    let place = match checked_place(profile, plan, repos) {
        Ok(Some(Checked::Tracked(place))) => place,
        Ok(Some(Checked::Untracked(place))) => {
            return work
                .map(|work| untracked(work, &place).problem())
                .into_iter()
                .collect();
        }
        _ => return Vec::new(),
    };
    let mut problems = Vec::new();
    let issues = issues_worked_on(plan, repos, &place);
    for place in written(&issues, &place) {
        match check_place(profile, &place, repos, &issues, seen).await {
            Err(Unsafe::Refused(refused)) => problems.push(refused.problem()),
            Err(Unsafe::Unresolved(readers)) => problems.push(Problem {
                step: None,
                claim: None,
                code: Some(UNRESOLVED),
                error: true,
                info: false,
                details: Vec::new(),
                message: unresolved(&repos.unknown, &place, readers),
                fixes: dont_track(),
            }),
            Ok(()) | Err(Unsafe::Unknown(_)) => {}
        }
    }
    problems
}

/// Checks tracking `plan`'s run in `place` as it starts, when it works in `repos`, with who can
/// read them read again by `seen`: a refusal (see [`refused`]), or an error when who can read the
/// tracker couldn't be read, or when it isn't private and the repositories of some of the run's
/// folders are unknown, so the run isn't tracked there.
pub(super) async fn at_start(
    profile: &Profile,
    plan: &Plan,
    place: &Place,
    repos: &WorkRepos,
    seen: &dyn Visibility,
) -> Result<()> {
    let issues = issues_worked_on(plan, repos, place);
    at_run(profile, place, repos, &issues, seen).await
}

/// [`at_start`] when the run goes on from the issues `tracked` kept, which it checks too (see
/// [`issues_kept`]).
pub(super) async fn at_resume(
    profile: &Profile,
    plan: &Plan,
    place: &Place,
    repos: &WorkRepos,
    tracked: &TrackedRun,
    seen: &dyn Visibility,
) -> Result<()> {
    let issues = issues_kept(plan, repos, place, tracked);
    at_run(profile, place, repos, &issues, seen).await
}

/// [`at_start`] of a run that works on `issues`.
async fn at_run(
    profile: &Profile,
    place: &Place,
    repos: &WorkRepos,
    issues: &[(Option<&str>, ResolvedIssue)],
    seen: &dyn Visibility,
) -> Result<()> {
    for place in written(issues, place) {
        match check_place(profile, &place, repos, issues, seen).await {
            Ok(()) => {}
            Err(Unsafe::Refused(refused)) => return Err(refused.into()),
            Err(Unsafe::Unresolved(readers)) => {
                bail!("{}", unresolved(&repos.unknown, &place, readers));
            }
            Err(Unsafe::Unknown(e)) => {
                return Err(e.context(format!(
                    "couldn't check who can read {place}, so the run isn't tracked there"
                )));
            }
        }
    }
    Ok(())
}

/// Where the issues filed about `plan`'s run once it ended go, such as its performance fixes
/// (see [`super::open_for_run`]), when it worked in `repos`: the GitHub tracker it is tracked
/// in (see [`Slot::for_run`]), checked as when the run starts (see [`at_start`]), as `seen`
/// reads who can read them. A run in a repository on another host than the linked tracker's,
/// with no tracker of its own, is refused as the plan check says it (see [`untracked`]), and
/// nothing is filed about a run that isn't tracked or is tracked in Azure Boards. None when no
/// tracker is linked to track it.
pub(super) async fn at_filing(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
    seen: &dyn Visibility,
) -> Result<Option<TrackerConfig>> {
    if plan.track == Some(Track::Off) {
        bail!("this run isn't tracked (track: off), so no issue is filed about it");
    }
    let work = repos.one();
    let Some((_, config)) = Slot::for_run(profile, plan, repos)? else {
        return match (&work, checked_place(profile, plan, repos)?) {
            (Some(work), Some(Checked::Untracked(place))) => Err(untracked(work, &place).into()),
            (_, Some(Checked::Tracked(place))) => {
                bail!(
                    "this run is tracked in Azure Boards ({place}), where no issue is filed about it"
                )
            }
            (Some(work), None)
                if matches!(super::mapping::of_repo(profile, work)?, Some(Mapped::Off)) =>
            {
                bail!(
                    "{work}'s runs aren't tracked, so no issue is filed about this run: map it to \
                     a tracker (proofkin tracker link <tracker> --repo {})",
                    repo_arg(work)
                )
            }
            _ => Ok(None),
        };
    };
    at_start(profile, plan, &Place::of_config(&config), repos, seen).await?;
    Ok(Some(config))
}

/// Where `plan`'s stopped or restarted run `tracked`, which works in `repos`, was tracked in
/// Azure Boards.
pub(super) fn boards_place(
    profile: &Profile,
    plan: &Plan,
    tracked: &TrackedRun,
    repos: &WorkRepos,
) -> Result<Place> {
    let project = tracked
        .repo
        .as_deref()
        .context("the run's Azure DevOps project is unknown")?;
    let project = BoardsProject::parse(project)?;
    Ok(Place::Boards {
        repo: boards_repo(profile, plan, repos, &project),
        project,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, Seen, config, known};
    use crate::tracker::tracking::{resume_seen, start_seen, take_up_seen};

    const GHE: &str = "corp.ghe.com";

    fn repo(host: &str, slug: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: slug.into(),
        }
    }

    /// A profile signed in to github.com, its tracker link acme/app there.
    fn linked_profile(dir: &Path) -> Profile {
        let mut profile = Profile::open_in(dir, "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        config().save(&profile.tracker_path()).unwrap();
        profile
    }

    fn working_in(repo: &RepoRef) -> PlanInfo {
        PlanInfo {
            repos: known(repo),
            ..PlanInfo::default()
        }
    }

    fn track_off() -> Vec<Fix> {
        vec![Fix {
            label: "Don't track this run".into(),
            edits: vec![Edit::SetHeader {
                header: "track",
                value: Some("off".into()),
            }],
        }]
    }

    #[tokio::test]
    async fn a_ghe_repositorys_run_isnt_tracked_in_the_public_github_com_tracker_and_the_check_says_how_to_track_it()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let app = repo(GHE, "acme/app");
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("corp.ghe.com/acme/app", Readers::Public),
        ]);
        let plan = Plan::parse("kind: feature\ndo @worker:app Work on it").unwrap();

        // It isn't tracked there: its start makes nothing, and asks GitHub nothing.
        let info = working_in(&app);
        let started = start_seen(&profile, &plan, "r1", "boss", &info, &seen).await;
        assert!(started.unwrap().is_none());
        assert_eq!(seen.asked(), 0);

        let problems = problems_seen(&profile, &plan, Some(&app), &known(&app), &seen).await;
        assert_eq!(problems.len(), 1, "{problems:?}");
        let error = &problems[0];
        assert!(error.error);
        assert_eq!(error.code, Some("tracker_host"));
        assert_eq!(
            error.message,
            "corp.ghe.com/acme/app is on corp.ghe.com, and the profile's tracker \
             github.com/acme/app is on github.com, which tracks only the repositories on its \
             host that have no tracker of their own: this run isn't tracked. Track it in its own \
             issues (proofkin tracker link own --repo corp.ghe.com/acme/app), map it to a \
             tracker (proofkin tracker link <tracker> --repo corp.ghe.com/acme/app), or add \
             track: off"
        );
        assert_eq!(error.fixes, track_off());

        // A plan's tracker: maps nothing: it is refused when it starts too.
        let named = Plan::parse("tracker: acme/app\ndo @worker:app Work on it").unwrap();
        let problems = problems_seen(&profile, &named, Some(&app), &known(&app), &seen).await;
        assert_eq!(problems[0].code, Some("tracker_host"));
        assert!(
            problems[0].message.starts_with(
                "corp.ghe.com/acme/app is on corp.ghe.com, but this run would be tracked in \
                 github.com/acme/app on github.com, which the repository isn't mapped to."
            ),
            "{}",
            problems[0].message
        );
        let err = start_seen(&profile, &named, "r2", "boss", &info, &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_host", "{err:#}");

        // Each fix passes: mapped to its own issues, or track: off.
        let off = Plan::parse("track: off\ndo @worker:app Work on it").unwrap();
        assert_eq!(
            problems_seen(&profile, &off, Some(&app), &known(&app), &seen).await,
            []
        );
        RepoTrackers::update(&profile, |trackers| {
            trackers.map(app.clone(), TrackerRef::Own, None);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            problems_seen(&profile, &plan, Some(&app), &known(&app), &seen).await,
            []
        );
    }

    #[tokio::test]
    async fn a_private_repositorys_feature_run_with_a_public_tracker_is_refused_at_the_check_its_start_and_its_resume()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let docs = repo("github.com", "acme/docs");
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/docs", Readers::Private),
        ]);
        let plan = Plan::parse("kind: feature\ndo @worker:docs Work on it").unwrap();

        let problems = problems_seen(&profile, &plan, Some(&docs), &known(&docs), &seen).await;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].error);
        assert_eq!(problems[0].code, Some("tracker_readers"));
        assert!(
            problems[0].message.starts_with(
                "github.com/acme/docs is private, but this run would be tracked in \
                 github.com/acme/app, which is public: more people could read the run there \
                 than can read the repository. Track it in its own issues (proofkin tracker \
                 link own --repo github.com/acme/docs)"
            ),
            "{}",
            problems[0].message
        );
        assert_eq!(problems[0].fixes, track_off());

        // Every run that starts, as the web UI's, the scheduler's and the Inbox's do.
        let info = working_in(&docs);
        let err = start_seen(&profile, &plan, "r1", "boss", &info, &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers");

        // A stopped run that resumes, and one that goes on after a restart, on its issues there.
        let tracked = TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(IssueRef {
                number: 5,
                url: "https://github.com/acme/app/issues/5".into(),
            }),
            ..TrackedRun::default()
        };
        let err = take_up_seen(&profile, &plan, "r2", "boss", &tracked, &info, &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers");
        let err = resume_seen(&profile, &plan, "r1", "boss", &tracked, &info, &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers");

        // A step's issue named in a public repository is written to as well.
        let place = run_place(&profile, &plan, &known(&docs)).unwrap().unwrap();
        let private_tracker = Seen::new(&[
            ("github.com/acme/app", Readers::Private),
            ("github.com/acme/site", Readers::Public),
            ("github.com/acme/docs", Readers::Private),
        ]);
        at_start(&profile, &plan, &place, &known(&docs), &private_tracker)
            .await
            .unwrap();
        let named = Plan::parse("do @worker:docs issue=acme/site#4 Work on it").unwrap();
        let err = at_start(&profile, &named, &place, &known(&docs), &private_tracker)
            .await
            .err()
            .unwrap();
        assert!(
            refused(&err)
                .unwrap()
                .message
                .contains("tracked in github.com/acme/site, which is public"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn a_private_repositorys_issue_never_has_a_run_that_writes_to_a_public_tracker() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::tracker::testing::two_hosts_profile(dir.path());
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/keys", Readers::Private),
            ("corp.ghe.com/acme/app", Readers::Private),
        ]);
        let works = |plan: &Plan| work_repositories(&profile, plan, &[], &SquadStore::default());

        // Its steps read the issue, though none works in its repository: what they answer would be
        // in the public tracker's issues.
        let plan = Plan::parse("fix @worker issue=acme/keys#497 Fix it").unwrap();
        let repos = works(&plan);
        let problems = problems_seen(&profile, &plan, None, &repos, &seen).await;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].error);
        assert_eq!(problems[0].code, Some("tracker_readers"));
        assert_eq!(
            problems[0].message,
            "step fix works on github.com/acme/keys#497, whose repository is private, but this \
             run would write to issues in github.com/acme/app, which is public: more people could \
             read of the issue there than can read its repository. Track the run in \
             github.com/acme/keys (tracker: github.com/acme/keys) with only issues of that \
             repository, or add track: off"
        );
        assert_eq!(problems[0].fixes, track_off());

        // Nor does it start, resume or go on after a restart.
        let info = info_of(&repos);
        let tracked = TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(IssueRef {
                number: 5,
                url: "https://github.com/acme/app/issues/5".into(),
            }),
            ..TrackedRun::default()
        };
        let errors = [
            start_seen(&profile, &plan, "r1", "boss", &info, &seen)
                .await
                .err(),
            take_up_seen(&profile, &plan, "r2", "boss", &tracked, &info, &seen)
                .await
                .err(),
            resume_seen(&profile, &plan, "r1", "boss", &tracked, &info, &seen)
                .await
                .err(),
        ];
        for err in errors {
            assert_eq!(refused(&err.unwrap()).unwrap().code, "tracker_readers");
        }

        // A public issue beside it, which the run would comment on, is refused as well, even in
        // the private repository's own tracker; alone there, it passes.
        let own = "tracker: acme/keys\nfix @worker issue=#497 Fix it";
        let beside = format!("{own}\nother @worker issue=acme/app#497 Fix that");
        for (text, codes) in [(own, vec![]), (&beside, vec![Some("tracker_readers")])] {
            let plan = Plan::parse(text).unwrap();
            let found = problems_seen(&profile, &plan, None, &works(&plan), &seen).await;
            let found: Vec<_> = found.iter().map(|p| p.code).collect();
            assert_eq!(found, codes, "{text}");
        }

        // The private issue of the public one's name and number on another host is told apart: its
        // run is in its own repository, and nothing asks about the public one.
        crate::project::tests::save_shop(&profile, &["corp.ghe.com/acme/app"], None);
        let plan = Plan::parse("project: shop\nfix @worker issue=#497 Fix it").unwrap();
        let repos = works(&plan);
        let place = run_place(&profile, &plan, &repos).unwrap().unwrap();
        assert_eq!(place.to_string(), "corp.ghe.com/acme/app");
        let asked = seen.asked();
        let problems = problems_seen(&profile, &plan, None, &repos, &seen).await;
        assert_eq!(problems, []);
        assert_eq!(seen.asked(), asked);
        // A resumed run tracked beside the public one is refused too.
        let github = Place::of_config(&config());
        let err = at_start(&profile, &plan, &github, &repos, &seen)
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(refused(&err).is_some(), "{text}");
        assert!(
            text.contains("works on corp.ghe.com/acme/app#497"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_run_on_a_private_issue_never_writes_to_its_steps_public_one() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::tracker::testing::two_hosts_profile(dir.path());
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/keys", Readers::Private),
        ]);
        let text = "track: acme/keys#497\nfix @worker issue=acme/app#12 Fix it";
        let plan = Plan::parse(text).unwrap();
        let repos = work_repositories(&profile, &plan, &[], &SquadStore::default());

        let problems = problems_seen(&profile, &plan, None, &repos, &seen).await;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].error);
        assert_eq!(problems[0].code, Some("tracker_readers"));
        assert!(
            problems[0].message.starts_with(
                "this run works on github.com/acme/keys#497, whose repository is private, but it \
                 would write to issues in github.com/acme/app, which is public: "
            ),
            "{}",
            problems[0].message
        );
        let err = start_seen(&profile, &plan, "r1", "boss", &info_of(&repos), &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers");

        // No more people read the step's issue: it passes.
        seen.set("github.com/acme/app", Readers::Private);
        let problems = problems_seen(&profile, &plan, None, &repos, &seen).await;
        assert_eq!(problems, []);
    }

    #[tokio::test]
    async fn a_resumed_run_is_checked_with_the_step_issues_it_kept() {
        let dir = tempfile::tempdir().unwrap();
        let profile = crate::tracker::testing::two_hosts_profile(dir.path());
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/keys", Readers::Private),
        ]);
        let kept = |repo: &str, number| IssueRef {
            number,
            url: format!("https://github.com/{repo}/issues/{number}"),
        };
        let tracked = |repo: &str, step: &str, issue| TrackedRun {
            repo: Some(repo.into()),
            issue: Some(kept(repo, 5)),
            steps: [(step.to_owned(), issue)].into_iter().collect(),
            ..TrackedRun::default()
        };
        let works = |plan: &Plan| work_repositories(&profile, plan, &[], &SquadStore::default());

        // The step's #497 was acme/keys' when the run started; the project has it in the public
        // tracker now.
        crate::project::tests::save_shop(
            &profile,
            &["github.com/acme/app"],
            Some("github.com/acme/app"),
        );
        let plan = Plan::parse("project: shop\nfix @worker issue=#497 Fix it").unwrap();
        let repos = works(&plan);
        assert_eq!(
            problems_seen(&profile, &plan, None, &repos, &seen).await,
            []
        );
        let run = tracked("acme/app", "fix", kept("acme/keys", 497));
        let info = info_of(&repos);
        let errors = [
            take_up_seen(&profile, &plan, "r2", "boss", &run, &info, &seen)
                .await
                .err(),
            resume_seen(&profile, &plan, "r1", "boss", &run, &info, &seen)
                .await
                .err(),
        ];
        for err in errors {
            let err = err.unwrap();
            let text = format!("{err:#}");
            assert_eq!(refused(&err).unwrap().code, "tracker_readers", "{text}");
            assert!(
                text.contains("step fix works on github.com/acme/keys#497"),
                "{text}"
            );
        }

        // An issue the run made for a step in its private tracker is no issue it was given.
        let text = "tracker: acme/keys\nfix @worker issue=acme/app#12 Fix it\nnote @worker Note it";
        let plan = Plan::parse(text).unwrap();
        let repos = works(&plan);
        let place = run_place(&profile, &plan, &repos).unwrap().unwrap();
        let run = tracked("acme/keys", "note", kept("acme/keys", 6));
        at_resume(&profile, &plan, &place, &repos, &run, &seen)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_internal_repositorys_run_with_a_public_tracker_is_refused_on_github_and_azure_boards()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let intranet = repo("github.com", "acme/intranet");
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/intranet", Readers::Internal),
        ]);
        let plan = Plan::parse("do @worker:intranet Work on it").unwrap();
        let info = working_in(&intranet);
        let err = start_seen(&profile, &plan, "r1", "boss", &info, &seen)
            .await
            .err()
            .unwrap();
        let refusal = refused(&err).unwrap();
        assert!(
            refusal
                .message
                .starts_with("github.com/acme/intranet is internal, but this run would be tracked in github.com/acme/app, which is public"),
            "{refusal}"
        );
        // An internal tracker is refused for a private repository, and a private one passes.
        seen.set("github.com/acme/app", Readers::Internal);
        seen.set("github.com/acme/intranet", Readers::Private);
        assert!(
            problems_seen(&profile, &plan, Some(&intranet), &known(&intranet), &seen)
                .await
                .iter()
                .any(|p| p.code == Some("tracker_readers"))
        );
        seen.set("github.com/acme/app", Readers::Private);
        assert_eq!(
            problems_seen(&profile, &plan, Some(&intranet), &known(&intranet), &seen).await,
            []
        );

        // Azure Boards alike: a public project's Boards for an internal Azure Repos repository.
        let web = repo(crate::repo_account::AZURE_HOST, "acme/intranet/web");
        let boards = Seen::new(&[
            ("ado:acme/shop", Readers::Public),
            ("ado:acme/intranet", Readers::Internal),
        ]);
        let plan = Plan::parse("tracker: ado:acme/shop\ndo @worker:web Work on it").unwrap();
        let err = start_seen(&profile, &plan, "r2", "boss", &working_in(&web), &boards)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers", "{err:#}");
        let tracked = TrackedRun {
            repo: Some("ado:acme/shop".into()),
            ..TrackedRun::default()
        };
        let err = take_up_seen(
            &profile,
            &plan,
            "r3",
            "boss",
            &tracked,
            &working_in(&web),
            &boards,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers", "{err:#}");
    }

    #[tokio::test]
    async fn a_tracker_made_public_after_the_plan_check_is_refused_when_the_run_starts() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let docs = repo("github.com", "acme/docs");
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Private),
            ("github.com/acme/docs", Readers::Private),
        ]);
        let plan = Plan::parse("kind: bug\ndo @worker:docs Fix it").unwrap();
        assert_eq!(
            problems_seen(&profile, &plan, Some(&docs), &known(&docs), &seen).await,
            []
        );
        seen.set("github.com/acme/app", Readers::Public);
        let err = start_seen(&profile, &plan, "r1", "boss", &working_in(&docs), &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers", "{err:#}");
    }

    /// Files fix F1 of a perf check's analysis about a run of `plan` that worked in `repos`, as
    /// the run dialog's File issues does, through `fake`: where the run is tracked, once the
    /// guard lets it (see [`at_filing`]). Where it was filed.
    async fn file_fix(
        profile: &Profile,
        plan: &Plan,
        repos: &WorkRepos,
        seen: &Seen,
        fake: &Arc<Fake>,
    ) -> Result<String> {
        let report = crate::perf::PerfReport {
            check: crate::perf::CHECK.into(),
            analysis: Some(crate::perf::Analysis {
                slowest: "GET /search".into(),
                summary: String::new(),
                fixes: vec![crate::perf::Fix {
                    id: "F1".into(),
                    title: "Cache the search index".into(),
                    cause: "Every search rebuilds the index.".into(),
                    place: "src/search.rs search()".into(),
                    fix: "Build it once.".into(),
                }],
            }),
            ..Default::default()
        };
        let config = at_filing(profile, plan, repos, seen)
            .await?
            .context("no tracker is linked")?;
        let place = Place::of_config(&config).to_string();
        let tracker = Tracker::connect(fake.clone(), config).await?;
        for (_, filed) in crate::perf::file_fixes(&tracker, &report, &["F1".to_owned()], "r1").await
        {
            filed?;
        }
        Ok(place)
    }

    #[tokio::test]
    async fn a_private_repositorys_perf_fixes_are_refused_for_the_public_profile_tracker_and_create_no_issue()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let docs = repo("github.com", "acme/docs");
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/docs", Readers::Private),
        ]);
        // A perf check's run in folder docs, its plan as the run keeps it.
        let plan = Plan::parse(
            "claim: T-1 perf passes on worker:docs\n\
             task @worker:docs using copilot verify=perf claims=T-1 Run checks perf in folder docs",
        )
        .unwrap();
        let fake = Fake::with(&[]);

        // Refused with the guard's message and fixes, before any issue is made.
        let err = file_fix(&profile, &plan, &known(&docs), &seen, &fake)
            .await
            .unwrap_err();
        let refusal = refused(&err).unwrap();
        assert_eq!(refusal.code, "tracker_readers");
        assert!(
            refusal.message.starts_with(
                "github.com/acme/docs is private, but this run would be tracked in \
                 github.com/acme/app, which is public"
            ),
            "{refusal}"
        );
        assert_eq!(refusal.fixes, track_off());
        assert!(fake.calls("createIssue").is_empty());

        // Nor are a run's in a repository on another host, which isn't mapped to it.
        let ghe = repo(GHE, "acme/app");
        let err = file_fix(&profile, &plan, &known(&ghe), &seen, &fake)
            .await
            .unwrap_err();
        assert_eq!(refused(&err).unwrap().code, "tracker_host", "{err:#}");
        assert!(fake.calls("createIssue").is_empty());

        // Mapped to its own issues, the fix is filed there.
        RepoTrackers::update(&profile, |trackers| {
            trackers.map(docs.clone(), TrackerRef::Own, None);
            Ok(())
        })
        .unwrap();
        let filed = file_fix(&profile, &plan, &known(&docs), &seen, &fake)
            .await
            .unwrap();
        assert_eq!(filed, "github.com/acme/docs");
        assert_eq!(fake.calls("createIssue").len(), 1);
    }

    /// Squad #night, whose one member w1 holds folder app.
    fn night() -> SquadStore {
        SquadStore {
            squads: vec![crate::plan::Squad {
                name: "night".into(),
                members: vec!["w1".into()],
            }],
        }
    }

    /// w1 online, sharing folder app in `repo` (none: in no repository).
    fn w1_online(repo: Option<&str>) -> PeerInfo {
        PeerInfo {
            name: "w1".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![crate::llm::Provider::Copilot],
            shares: vec![crate::shares::ShareInfo {
                name: "app".into(),
                access: crate::llm::Access::WorkspaceWrite,
                repo: repo.map(str::to_owned),
                ..Default::default()
            }],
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

    /// Folder `name` linked as `host/slug`, as a profile records it.
    fn linked(name: &str, host: &str, slug: &str) -> crate::github::Repo {
        crate::github::Repo {
            name: name.into(),
            slug: slug.into(),
            host: host.into(),
            path: PathBuf::from(name),
            branch: "main".into(),
        }
    }

    /// What a run that works in `repos` tells its tracking.
    fn info_of(repos: &WorkRepos) -> PlanInfo {
        PlanInfo {
            repos: repos.clone(),
            ..PlanInfo::default()
        }
    }

    #[tokio::test]
    async fn an_offline_members_unrecorded_folder_isnt_tracked_in_a_public_tracker_and_the_check_says_so()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let seen = Seen::new(&[("github.com/acme/app", Readers::Public)]);
        // w1, the one member that holds folder app (a private repository, or one on another
        // host), is offline, and the profile has no record of the folder.
        let plan = Plan::parse("kind: feature\ndo #night:app Work on it").unwrap();
        let repos = work_repositories(&profile, &plan, &[], &night());
        assert_eq!(
            repos,
            WorkRepos {
                known: Vec::new(),
                unknown: vec!["app".into()],
                project_hosts: Vec::new(),
                repo_hosts: Vec::new(),
                issues: IssuePlaces::default(),
            }
        );

        // The check says so, with its fix.
        let problems = problems_seen(&profile, &plan, None, &repos, &seen).await;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].error);
        assert_eq!(problems[0].code, Some("tracker_repo_unknown"));
        assert_eq!(
            problems[0].message,
            "the repository of folder 'app' is unknown: no member that holds it is online, and \
             the profile has no record of it. This run would be tracked in github.com/acme/app, \
             which is public, so it isn't tracked there. Bring a member that holds the folder \
             online, or add track: off"
        );
        assert_eq!(problems[0].fixes, track_off());

        // It isn't tracked in the public tracker as it starts, resumes a stopped run, or goes on
        // after a restart on its issues there: it goes on untracked, as nothing refused it.
        let info = info_of(&repos);
        let tracked = TrackedRun {
            repo: Some("acme/app".into()),
            issue: Some(IssueRef {
                number: 5,
                url: "https://github.com/acme/app/issues/5".into(),
            }),
            ..TrackedRun::default()
        };
        let errors = [
            start_seen(&profile, &plan, "r1", "boss", &info, &seen)
                .await
                .err(),
            take_up_seen(&profile, &plan, "r2", "boss", &tracked, &info, &seen)
                .await
                .err(),
            resume_seen(&profile, &plan, "r1", "boss", &tracked, &info, &seen)
                .await
                .err(),
        ];
        for err in errors {
            let err = err.unwrap();
            assert!(refused(&err).is_none(), "{err:#}");
            assert!(
                format!("{err:#}").starts_with("the repository of folder 'app' is unknown"),
                "{err:#}"
            );
        }

        // A private tracker tracks it, and track: off clears the check.
        let place = run_place(&profile, &plan, &repos).unwrap().unwrap();
        seen.set("github.com/acme/app", Readers::Private);
        at_start(&profile, &plan, &place, &repos, &seen)
            .await
            .unwrap();
        assert_eq!(
            problems_seen(&profile, &plan, None, &repos, &seen).await,
            []
        );
        seen.set("github.com/acme/app", Readers::Public);
        let off = Plan::parse("track: off\ndo #night:app Work on it").unwrap();
        assert_eq!(problems_seen(&profile, &off, None, &repos, &seen).await, []);

        // Online, w1 says which: a folder it holds in no repository is in none, as before.
        let online = work_repositories(&profile, &plan, &[w1_online(None)], &night());
        assert!(online.none(), "{online:?}");
        let docs = work_repositories(&profile, &plan, &[w1_online(Some("acme/docs"))], &night());
        assert_eq!(docs, known(&repo("github.com", "acme/docs")));
    }

    #[tokio::test]
    async fn an_offline_members_folder_is_checked_as_the_profile_recorded_its_repository() {
        let dir = tempfile::tempdir().unwrap();
        let profile = linked_profile(dir.path());
        let docs = repo("github.com", "acme/docs");
        let seen = Seen::new(&[
            ("github.com/acme/app", Readers::Public),
            ("github.com/acme/docs", Readers::Private),
        ]);
        let plan = Plan::parse("kind: feature\ndo #night:app Work on it").unwrap();

        // The profile links folder app as private acme/docs: while w1 is offline, the guard
        // checks that repository, and refuses the public tracker at the check and the start.
        let mut store = crate::github::RepoStore {
            repos: vec![linked("app", "github.com", "acme/docs")],
        };
        store.save(&profile.repos_path()).unwrap();
        let repos = work_repositories(&profile, &plan, &[], &night());
        assert_eq!(repos, known(&docs));
        let problems = problems_seen(&profile, &plan, Some(&docs), &repos, &seen).await;
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert_eq!(problems[0].code, Some("tracker_readers"));
        let err = start_seen(&profile, &plan, "r1", "boss", &info_of(&repos), &seen)
            .await
            .err()
            .unwrap();
        assert_eq!(refused(&err).unwrap().code, "tracker_readers", "{err:#}");

        // So do w1's own record, as a digital worker Connect a repository cloned it on, and
        // Connect's reading copy for its own peers: in a repository on another host, the run
        // isn't tracked in the github.com tracker, and the check says how to track it.
        std::fs::remove_file(profile.repos_path()).unwrap();
        let mut w1 = Profile::open_in(dir.path(), "w1").unwrap();
        w1.config.owner = Some("boss".into());
        w1.save().unwrap();
        let ghe = repo(GHE, "acme/app");
        store.repos = vec![linked("app", GHE, "acme/app")];
        let reading = crate::repo_connect::reading_copies(&profile).unwrap();
        for record in [w1.repos_path(), reading] {
            store.save(&record).unwrap();
            let repos = work_repositories(&profile, &plan, &[], &night());
            assert_eq!(repos, known(&ghe), "{}", record.display());
            let started = start_seen(&profile, &plan, "r2", "boss", &info_of(&repos), &seen).await;
            assert!(started.unwrap().is_none(), "{}", record.display());
            let problems = problems_seen(&profile, &plan, Some(&ghe), &repos, &seen).await;
            assert_eq!(problems[0].code, Some("tracker_host"), "{problems:?}");
            std::fs::remove_file(&record).unwrap();
        }
    }
}
