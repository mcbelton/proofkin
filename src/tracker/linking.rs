//! Linking and opening a profile's trackers, and where a plan's run is tracked.

use super::mapping::{Mapped, of_project, own_host, same_repo};
use super::*;
use crate::repo_account::RepoRef;

/// Checks a repository and optional board before linking it, with the account the tracker will
/// act with (see [`TrackerConfig::credentials`]). A board that doesn't work is in the returned
/// tracker's `board_problem`.
pub async fn prepare_link(profile: &Profile, repo: &str, project: Option<&str>) -> Result<Tracker> {
    let signed_in = profile.github()?;
    let own_host = signed_in.host.clone();
    let (host, slug) = crate::github::parse_repo(repo, &own_host)?;
    if host != own_host {
        bail!(
            "{slug} is on {host}, but profile '{}' is signed in to {own_host}",
            profile.name,
        );
    }
    let project = project
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| parse_project(p, &host))
        .transpose()?;
    let config = TrackerConfig {
        repo: slug,
        host,
        project,
        open_runs: Vec::new(),
        accepted_reopens: BTreeMap::new(),
        hide_plan_details: false,
        new_issues: NewIssues::default(),
    };
    let creds = match super::mapping::tracker_account(profile, &config.host, &config.repo)? {
        super::mapping::TrackerAccount::Profile => signed_in,
        super::mapping::TrackerAccount::Kept(_) => {
            config
                .credentials(profile, &crate::repo_account::Cli::gh())
                .await?
        }
    };
    let mut tracker = Tracker::connect(Arc::new(GhApi::new(creds)), config).await?;
    tracker.note_newest_issue().await;
    Ok(tracker)
}

impl Tracker {
    /// Saves the link, keeping the open runs of the repository it had and how far it looked
    /// for new issues there, which new issues go on the board and, unless `plan_details`
    /// says, whether plan records show the plan's details. It replaces the
    /// slot's link to an Azure DevOps project, if it had one (see [`BoardsLink`]).
    pub fn save_link(
        &mut self,
        profile: &Profile,
        slot: Slot,
        plan_details: Option<bool>,
    ) -> Result<()> {
        let path = slot.path(profile);
        let _lock = FileLock::acquire(&path)?;
        let boards = slot.boards_path(profile);
        // Where looks for new issues start, as the link was prepared (see
        // [`Tracker::note_newest_issue`]): how far an earlier link to the repository looked
        // goes first.
        let noted = self.config.new_issues.after.take();
        if let Some(old) = TrackerConfig::load(&path)? {
            self.config.hide_plan_details = old.hide_plan_details;
            self.config.new_issues.add = old.new_issues.add.clone();
            if old.same_repo(&self.config) {
                self.config.open_runs = old.open_runs;
                self.config.accepted_reopens = old.accepted_reopens;
                self.config.new_issues.after = old.new_issues.after;
            }
        } else if let Some(old) = BoardsLink::load(&boards)? {
            self.config.hide_plan_details = old.hide_plan_details;
        }
        if let Some(shown) = plan_details {
            self.config.hide_plan_details = !shown;
        }
        // Turned off, its first look once turned on notes where to start.
        if self.config.new_issues.add != NewIssueFilter::Off {
            self.config.new_issues.after = self.config.new_issues.after.or(noted);
        }
        self.config.save(&path)?;
        remove_link(&boards)?;
        Ok(())
    }
}

/// Removes the link kept at `path`; whether there was one.
pub(super) fn remove_link(path: &Path) -> Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("unlinking {}", path.display())),
    }
}

pub async fn link(
    profile: &Profile,
    slot: Slot,
    repo: &str,
    project: Option<&str>,
    plan_details: Option<bool>,
) -> Result<Tracker> {
    let mut tracker = prepare_link(profile, repo, project).await?;
    tracker.save_link(profile, slot, plan_details)?;
    Ok(tracker)
}

/// Unlinks `slot`'s tracker: its GitHub repository or its Azure DevOps project. Whether it
/// had one.
pub fn unlink(profile: &Profile, slot: Slot) -> Result<bool> {
    let path = slot.path(profile);
    let _lock = FileLock::acquire(&path)?;
    let github = remove_link(&path)?;
    let boards = remove_link(&slot.boards_path(profile))?;
    Ok(github || boards)
}

pub async fn open(profile: &Profile, slot: Slot) -> Result<Option<Tracker>> {
    match TrackerConfig::load(&slot.path(profile))? {
        Some(config) => config.connect(profile).await.map(Some),
        None => Ok(None),
    }
}

/// The tracker for issues of `kind`, as a plan of that kind's run would use it: the tasks
/// tracker for tasks, if it is linked, else the tracker; none if it isn't linked.
pub async fn open_for(profile: &Profile, kind: Kind) -> Result<Option<Tracker>> {
    match TrackerConfig::for_kind(profile, kind)? {
        Some(config) => config.connect(profile).await.map(Some),
        None => Ok(None),
    }
}

/// The tracker the issues filed about `plan`'s run once it ended go to, such as its
/// performance fixes (see [`crate::perf::file_fixes`]), when it worked in `repos` (see
/// [`work_repositories`]): the GitHub tracker it is tracked in (see [`Slot::for_run`]), with
/// who can read it and the repositories read again, as when the run starts. The privacy
/// guard's refusal (see [`super::refused`]) when more people can read it than can read one of
/// the repositories, or it is on another host than one's that the owner didn't map there; an
/// error when the run isn't tracked on GitHub; none when no tracker is linked to track it.
pub async fn open_for_run(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<Tracker>> {
    match guard::at_filing(profile, plan, repos, &guard::Live(profile)).await? {
        Some(config) => config.connect(profile).await.map(Some),
        None => Ok(None),
    }
}

/// Opens a repository on the profile's GitHub host, with the board a run would use.
pub async fn open_repo(profile: &Profile, repo: &str, preferred: Slot) -> Result<Tracker> {
    TrackerConfig::for_board(profile, Some(repo), preferred)?
        .connect(profile)
        .await
}

/// The issue destination and who can see it, without connecting to its board.
#[derive(Debug, Clone)]
pub struct Destination {
    pub repo: String,
    pub visibility: Option<String>,
}

impl TrackerConfig {
    /// Resolve the same board as `open_repo` or the linked tracker, without needing
    /// GitHub to be up to pause a backlog or read a saved plan.
    pub fn for_board(profile: &Profile, repo: Option<&str>, preferred: Slot) -> Result<Self> {
        let Some(repo) = repo else {
            return Self::load(&preferred.path(profile))?.context("this agent has no tracker");
        };
        if !crate::github::valid_repo_slug(repo) {
            bail!("expected a GitHub repository as owner/repo, got {repo:?}");
        }
        let (_, config) = Slot::for_repo(profile, repo, &github_host(profile)?, preferred)?;
        Ok(config)
    }

    /// The linked tracker [`open_for`] opens for issues of `kind`.
    pub(crate) fn for_kind(profile: &Profile, kind: Kind) -> Result<Option<Self>> {
        Ok(Slot::find(profile, Slot::defaults(Some(kind)), |_| true)?.map(|(_, config)| config))
    }

    pub async fn destination(self, profile: &Profile) -> Destination {
        let visibility = match self.api(profile).await {
            Ok(api) => repository(api.as_ref(), &self)
                .await
                .ok()
                .and_then(|data| visibility(&data["repository"])),
            Err(_) => None,
        };
        Destination {
            repo: self.repo,
            visibility,
        }
    }
}

impl Destination {
    /// The plan check's warning when a task that works in no repository would have public
    /// issues here, or who can read them couldn't be checked. A run that works in repositories
    /// is held to the privacy guard instead (see [`super::guard_problems`]).
    pub fn warning(&self, plan: &Plan) -> Option<Problem> {
        if plan.kind != Some(Kind::Task) || plan.track == Some(Track::Off) {
            return None;
        }
        let message = match self.visibility.as_deref() {
            Some("public") => format!(
                "this task's issues would be public in {}: name a private repository with tracker: owner/repo, link one for tasks (proofkin tracker link <owner/repo> --for tasks), or add track: off",
                self.repo
            ),
            None => format!(
                "couldn't check who can read this task's issues in {}: confirm the repository is private, or add track: off",
                self.repo
            ),
            _ => return None,
        };
        Some(Problem {
            step: None,
            claim: None,
            code: None,
            error: false,
            info: false,
            details: Vec::new(),
            message,
            fixes: Vec::new(),
        })
    }
}

/// The plan check's suggestion to track a plan with its work, when it works in one repository
/// on the linked tracker's host and is tracked in another: a warning. A repository on another
/// host, which no linked tracker tracks unless the owner mapped it, gets the privacy guard's
/// error instead (see [`super::guard_problems`]).
pub fn work_repo_warning(
    profile: &Profile,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Option<Problem> {
    // A plan that names its repository (tracker:, or track: owner/repo#N) chose it; a
    // project's plan is tracked in its project's tracker, and its check says where its steps
    // work (crate::project::warnings).
    if plan.tracking_repo().is_some()
        || plan.project.is_some()
        || plan.track == Some(Track::Off)
        || plan.kind == Some(Kind::Task)
    {
        return None;
    }
    let (host, work) = crate::plan::work_repo(plan, peers, squads)?;
    let (_, config) = Slot::for_plan(profile, plan).ok().flatten()?;
    // A tracker header only names a repository on the profile's GitHub host.
    if !host.eq_ignore_ascii_case(&config.host)
        || github_host(profile).is_ok_and(|selected| !host.eq_ignore_ascii_case(&selected))
        || work.eq_ignore_ascii_case(&config.repo)
    {
        return None;
    }
    let tracked = &config.repo;
    let mut message = format!(
        "this plan works in {work} but is tracked in {tracked}: add tracker: {work} to track it with its work"
    );
    let mut edits = vec![Edit::SetHeader {
        header: "tracker",
        value: Some(work.to_owned()),
    }];
    let label = if let Some(issue) = plan.run_issue() {
        message.push_str(&format!(" (with a new run issue instead of {issue})"));
        edits.push(Edit::SetHeader {
            header: "track",
            value: None,
        });
        format!("Track on a new issue in {work}")
    } else {
        format!("Track in {work}")
    };
    // Keep bare step issue numbers pointing at their original repository.
    edits.extend(plan.steps.iter().filter_map(|step| {
        let NamedIssue::Local(number) = step.issue.as_ref()? else {
            return None;
        };
        Some(Edit::Add {
            step: step.id.clone(),
            option: format!("issue={tracked}#{number}"),
        })
    }));
    Some(Problem {
        step: None,
        claim: None,
        code: Some("tracker_work_repo"),
        error: false,
        info: false,
        details: Vec::new(),
        message,
        fixes: vec![Fix { label, edits }],
    })
}

pub(crate) fn check_issue_destination(plan: &Plan, default_repo: Option<&str>) -> Result<()> {
    if plan.track != Some(Track::Off)
        && plan.names_issues()
        && plan.tracking_repo().or(default_repo).is_none()
    {
        bail!("the plan names issues but has no tracking repository; add tracker: owner/repo");
    }
    plan.check_issues(default_repo)
}

/// The plans' tracker repository of `plan`: the one it names (`tracker:` or `track:`), else
/// its project's tracker (`project:`, as [`Slot::for_run`] finds it for a run that works in
/// `repos`), else the linked tracker's that would track it. Its `wait: #N` lines name issues
/// there. None for a run tracked in Azure Boards.
pub fn plans_repository(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<String>> {
    Ok(plans_tracker(profile, plan, repos)?.map(|tracker| tracker.slug))
}

/// [`plans_repository`] with the host it is on.
pub(crate) fn plans_tracker(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<RepoRef>> {
    if plan.boards_tracker().is_some() {
        return Ok(None);
    }
    if let Some(named) = named_tracker(profile, plan, repos)? {
        return Ok(Some(named));
    }
    match of_project(profile, plan, repos)? {
        Some(Mapped::Github { host, repo, .. }) => Ok(Some(RepoRef { host, slug: repo })),
        Some(_) => Ok(None),
        None => Ok(
            Slot::default_for_plan(profile, plan)?.map(|(_, config)| RepoRef {
                host: config.host,
                slug: config.repo,
            }),
        ),
    }
}

/// Where a plan in `project` (none: in no project) that names no tracker is tracked, with
/// `peers` connected, whatever its steps work in: what a draft and a message go by before there
/// is a plan.
pub(crate) fn unnamed_tracker(
    profile: &Profile,
    project: Option<&crate::project::Project>,
    peers: &[PeerInfo],
) -> Result<Option<RepoRef>> {
    let mut plan = Plan::parse_lines("").0;
    plan.project = project.map(|project| project.name.clone());
    let repos = work_repositories(profile, &plan, peers, &SquadStore::default());
    plans_tracker(profile, &plan, &repos)
}

/// The repository `plan`, whose run works in `repos`, names as its tracker, on the host it
/// names, else the profile's. In a project, the issue `track:` names is where [`IssueResolver`]
/// places it; a bare number names none in a project tracked in Azure Boards.
pub(super) fn named_tracker(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<RepoRef>> {
    if plan.tracker.is_none()
        && plan.project.is_some()
        && let Some(issue) = plan.run_issue()
    {
        if issue.repo().is_none()
            && matches!(
                of_project(profile, plan, repos)?,
                Some(Mapped::Boards { .. })
            )
        {
            return Ok(None);
        }
        let resolver = IssueResolver::for_run_issue(profile, plan, repos)?;
        return Ok(Some(resolver.place(issue)?.repo));
    }
    Ok(plan.tracking_repo().map(|slug| RepoRef {
        slug: slug.to_owned(),
        host: plan
            .tracking_host()
            .map_or_else(|| own_host(profile), str::to_ascii_lowercase),
    }))
}

/// The repository whose issues the bare numbers of a run of `plan` that works in `repos` name:
/// the one the plan names, else its tracker's, as [`Slot::for_run`] finds it. None for a run
/// nothing tracks on GitHub.
pub fn run_repository(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Result<Option<String>> {
    Ok(run_tracker(profile, plan, repos)?.map(|tracker| tracker.slug))
}

/// [`run_repository`] with the host it is on.
pub(crate) fn run_tracker(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<RepoRef>> {
    if let Some(named) = named_tracker(profile, plan, repos)? {
        return Ok(Some(named));
    }
    Ok(
        Slot::for_run(profile, plan, repos)?.map(|(_, config)| RepoRef {
            host: config.host,
            slug: config.repo,
        }),
    )
}

/// Checks issue references without needing to connect to GitHub, and that the project the
/// plan names (`project:`) is one of the profile's, whose tracker is on one host for a run that
/// works in `repos` (see [`Slot::for_run`]). A run its project or the profile's link tracks in
/// Azure Boards names no GitHub issue. Each issue the plan names is the one [`IssueResolver`]
/// says, whose repository has an account connected on its host, and the run's own is no step's.
pub fn check_plan(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Result<()> {
    let in_project = crate::project::of_plan(profile, plan)?.is_some();
    if plan.track == Some(Track::Off) {
        check_issue_destination(plan, None)?;
        if in_project && plan.names_issues() {
            // Nothing reads them, so none needs an account.
            let steps = IssueResolver::for_steps(profile, plan, repos)?;
            return plan.check_own_issues(|issue| Ok(steps.place(issue)?.key()), None);
        }
        return Ok(());
    }
    let project = of_project(profile, plan, repos)?;
    if !plan.names_issues() {
        return check_issue_destination(plan, None);
    }
    let boards = match &project {
        Some(Mapped::Boards { project, .. }) => Some(project.clone()),
        Some(_) => None,
        None => boards::for_plan(profile, plan)?.map(|link| link.project),
    };
    if let Some(boards) = boards {
        bail!(
            "the run is tracked in Azure Boards ({boards}), where track: #N and issue= can't name \
             GitHub issues: leave them out, or track the run on GitHub with tracker: owner/repo"
        );
    }
    let tracker = match run_tracker(profile, plan, repos)? {
        Some(tracker) => Some(tracker),
        None => plans_tracker(profile, plan, repos)?,
    };
    check_issue_destination(plan, tracker.as_ref().map(|t| t.slug.as_str()))?;
    let Some(tracker) = tracker else {
        return Ok(());
    };
    let run = match plan.run_issue() {
        Some(issue) => {
            let run = IssueResolver::for_run_issue(profile, plan, repos)?.resolve(issue)?;
            if let Some(named) = &plan.tracker
                && !same_repo(&run.repo, &tracker)
            {
                bail!(
                    "tracker: {named} conflicts with track: {issue}, which is {run}; they must \
                     name the same repository"
                );
            }
            Some(run.key())
        }
        None => None,
    };
    let steps = IssueResolver::for_steps(profile, plan, repos)?;
    plan.check_own_issues(
        |issue| {
            let found = steps.resolve(issue)?;
            // A run reads and links its steps' issues on its tracker's host.
            if !found.repo.host.eq_ignore_ascii_case(&tracker.host) {
                bail!(
                    "issue={issue} is {found}, but the run is tracked in {tracker}, and a run's \
                     issues are all on one host: track it on {} with tracker:, or add track: off",
                    found.repo.host
                );
            }
            Ok(found.key())
        },
        run,
    )
}

/// The plan check's tracker problems of `plan`: its issue references (see [`check_plan`]), and
/// for a run that works in no repository (see [`WorkRepos::none`]), whether a task's issues
/// would be public. A run that works in repositories, or in folders whose repositories are
/// unknown, gets the privacy guard's errors instead (see [`super::guard_problems`]).
pub async fn check(profile: &Profile, plan: &Plan, repos: &WorkRepos) -> Option<Problem> {
    if let Err(err) = check_plan(profile, plan, repos) {
        return Some(Problem {
            step: None,
            claim: None,
            code: None,
            error: true,
            info: false,
            details: Vec::new(),
            message: format!("{err:#}"),
            fixes: Vec::new(),
        });
    }
    if plan.kind != Some(Kind::Task) || plan.track == Some(Track::Off) || !repos.none() {
        return None;
    }
    match Slot::for_run(profile, plan, repos) {
        Ok(Some((_, config))) => config.destination(profile).await.warning(plan),
        Ok(None) => None,
        Err(_) => Destination {
            repo: plan.tracking_repo()?.to_owned(),
            visibility: None,
        }
        .warning(plan),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::config;

    #[test]
    fn the_work_repo_warning_is_only_for_a_single_other_repository() {
        use crate::llm::{Access, Provider};
        use crate::shares::ShareInfo;

        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(dir.path(), "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        config().save(&profile.tracker_path()).unwrap();
        let share = |name: &str, repo: Option<&str>| ShareInfo {
            name: name.into(),
            repo: repo.map(str::to_owned),
            access: Access::Full,
            ..Default::default()
        };
        let worker = PeerInfo {
            name: "worker".into(),
            version: None,
            id: iroh::SecretKey::generate().public(),
            capabilities: vec![Provider::Copilot],
            shares: vec![
                share("docs", Some("acme/docs")),
                share("drafts", Some("Acme/Docs")),
                share("app", Some("acme/app")),
                share("notes", None),
                share("other-host", Some("code.example.com/acme/docs")),
            ],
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
        };
        let squads = SquadStore::default();
        let check = |text: &str| {
            let plan = Plan::parse(text).unwrap();
            work_repo_warning(&profile, &plan, std::slice::from_ref(&worker), &squads)
        };
        let doc = "docs @worker:docs Revise the docs";
        let line = |parts: &[&str]| parts.join("\n");
        for text in [
            doc.to_owned(),
            line(&[
                "docs #any:docs Revise the docs",
                "draft @worker:drafts Write it",
            ]),
            line(&[doc, "brief team @worker:app Prepare a brief"]),
            line(&[doc, "review after docs approve @me Review the docs"]),
            line(&[doc, "research @workiq Find relevant notes"]),
            line(&[doc, "summary @worker Summarize the result"]),
            line(&[doc, "notes @worker:notes Check the notes"]),
        ] {
            assert!(check(&text).is_some(), "{text}");
        }
        for text in [
            line(&["tracker: acme/app", doc]),
            line(&["track: acme/other#7", doc]),
            line(&["track: off", doc]),
            line(&["kind: task", doc]),
            line(&[doc, "app @worker:app Update the app"]),
            "app @worker:app Update the app".into(),
            "notes @worker:notes Check the notes".into(),
            "foreign @worker:other-host Check the docs".into(),
            "summary @worker Write a summary".into(),
        ] {
            assert_eq!(check(&text), None, "{text}");
        }
        let named = "docs @worker:docs issue=#12 Revise the docs";
        let warning = check(&line(&["track: #7", named])).unwrap();
        let fix = &warning.fixes[0];
        assert_eq!(fix.label, "Track on a new issue in acme/docs");
        assert_eq!(
            fix.edits,
            [
                Edit::SetHeader {
                    header: "tracker",
                    value: Some("acme/docs".into()),
                },
                Edit::SetHeader {
                    header: "track",
                    value: None,
                },
                Edit::Add {
                    step: "docs".into(),
                    option: "issue=acme/app#12".into(),
                },
            ]
        );
        let plan = Plan::parse(doc).unwrap();
        let (_, chosen) = Slot::for_plan(&profile, &plan).unwrap().unwrap();
        assert_eq!(chosen.repo, "acme/app", "the warning never moves tracking");
        std::fs::remove_file(profile.tracker_path()).unwrap();
        assert_eq!(
            check(doc),
            None,
            "without a tracker the plan stays untracked"
        );
    }
}
