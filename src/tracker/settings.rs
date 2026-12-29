//! Where a profile's trackers are and what they keep: the default tracker and the one for
//! `kind: task` plans ([`Slot`]), a linked tracker's settings, the open runs of other
//! repositories, and reading projects' and issues' references.

use super::*;

/// The default tracker or its override for `kind: task` plans.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    #[default]
    Main,
    Tasks,
}

impl Slot {
    pub fn path(self, profile: &Profile) -> PathBuf {
        match self {
            Self::Main => profile.tracker_path(),
            Self::Tasks => profile.tasks_tracker_path(),
        }
    }

    /// Where its link to an Azure DevOps project is kept (see [`BoardsLink`]): a slot links a
    /// GitHub repository (see [`Slot::path`]) or an Azure DevOps project, never both.
    pub fn boards_path(self, profile: &Profile) -> PathBuf {
        profile.dir.join(match self {
            Self::Main => "tracker-boards.json",
            Self::Tasks => "tracker-tasks-boards.json",
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Main => "tracker",
            Self::Tasks => "tasks tracker",
        }
    }

    pub(super) fn preferred(kind: Option<Kind>) -> Self {
        if kind == Some(Kind::Task) {
            Self::Tasks
        } else {
            Self::Main
        }
    }

    pub(super) fn ordered(self) -> [Self; 2] {
        match self {
            Self::Main => [Self::Main, Self::Tasks],
            Self::Tasks => [Self::Tasks, Self::Main],
        }
    }

    /// The slots whose link tracks a plan of `kind` that names no tracker, in order: the tasks
    /// tracker's first for a task.
    pub(super) fn defaults(kind: Option<Kind>) -> &'static [Self] {
        if kind == Some(Kind::Task) {
            &[Self::Tasks, Self::Main]
        } else {
            &[Self::Main]
        }
    }

    /// The linked GitHub tracker that would track `plan`'s run, which names none: none when
    /// the first linked slot links an Azure DevOps project (see [`super::boards::for_plan`]).
    pub(super) fn default_for_plan(
        profile: &Profile,
        plan: &Plan,
    ) -> Result<Option<(PathBuf, TrackerConfig)>> {
        for slot in Self::defaults(plan.kind) {
            if slot.boards_path(profile).is_file() {
                return Ok(None);
            }
            let path = slot.path(profile);
            if let Some(config) = TrackerConfig::load(&path)? {
                return Ok(Some((path, config)));
            }
        }
        Ok(None)
    }

    pub(super) fn for_plan(
        profile: &Profile,
        plan: &Plan,
    ) -> Result<Option<(OpenRuns, TrackerConfig)>> {
        Self::for_run(profile, plan, &WorkRepos::default())
    }

    /// The GitHub tracker of `plan`'s run, which works in `repos`: the repository its `tracker:`
    /// or `track:` names (on the host it names, else the profile's; the issue `track:` names in
    /// a project is where [`super::IssueResolver`] places it), else its project's
    /// tracker (see [`super::mapping::of_project`]), else the tracker the one repository it works
    /// in maps to (see [`super::mapping`]), else the linked tracker, for a run that works in no
    /// one repository or in one on that tracker's host. None when Azure Boards track it, or
    /// nothing does.
    pub(super) fn for_run(
        profile: &Profile,
        plan: &Plan,
        repos: &WorkRepos,
    ) -> Result<Option<(OpenRuns, TrackerConfig)>> {
        if plan.track == Some(Track::Off) || plan.boards_tracker().is_some() {
            return Ok(None);
        }
        if plan.project.is_some() && plan.tracker.is_none() && plan.run_issue().is_some() {
            if let Some(named) = super::linking::named_tracker(profile, plan, repos)? {
                let preferred = Self::preferred(plan.kind);
                return Self::for_repo(profile, &named.slug, &named.host, preferred).map(Some);
            }
        } else if let Some(repo) = plan.tracking_repo() {
            let host = match plan.tracking_host() {
                Some(host) => host.to_ascii_lowercase(),
                None => github_host(profile)?,
            };
            return Self::for_repo(profile, repo, &host, Self::preferred(plan.kind)).map(Some);
        }
        match super::mapping::of_run(profile, plan, repos)? {
            Some(super::mapping::Mapped::Github {
                host,
                repo,
                project,
            }) => {
                let (store, mut config) =
                    Self::for_repo(profile, &repo, &host, Self::preferred(plan.kind))?;
                if project.is_some() {
                    config.project = project;
                }
                return Ok(Some((store, config)));
            }
            Some(_) => return Ok(None),
            None => {}
        }
        Ok(Self::default_for_plan(profile, plan)?
            .filter(|(_, config)| {
                repos
                    .one()
                    .is_none_or(|work| work.host.eq_ignore_ascii_case(&config.host))
            })
            .map(|(path, config)| (OpenRuns::Linked(path), config)))
    }

    pub(super) fn for_repo(
        profile: &Profile,
        repo: &str,
        host: &str,
        preferred: Self,
    ) -> Result<(OpenRuns, TrackerConfig)> {
        if let Some((path, config)) = Self::find(profile, &preferred.ordered(), |config| {
            config.repo.eq_ignore_ascii_case(repo) && config.host == host
        })? {
            return Ok((OpenRuns::Linked(path), config));
        }
        let main = TrackerConfig::load(&Self::Main.path(profile))?;
        let hide_plan_details = main.as_ref().is_some_and(|main| main.hide_plan_details);
        let project = main
            .filter(|main| main.host == host)
            .and_then(|main| main.project);
        Ok((
            OpenRuns::Other(profile.tracker_runs_path()),
            TrackerConfig {
                repo: repo.to_owned(),
                host: host.to_owned(),
                project,
                open_runs: Vec::new(),
                accepted_reopens: BTreeMap::new(),
                hide_plan_details,
                new_issues: NewIssues::default(),
            },
        ))
    }

    pub(super) fn find(
        profile: &Profile,
        slots: &[Self],
        matches: impl Fn(&TrackerConfig) -> bool,
    ) -> Result<Option<(PathBuf, TrackerConfig)>> {
        for slot in slots {
            let path = slot.path(profile);
            if let Some(config) = TrackerConfig::load(&path)?
                && matches(&config)
            {
                return Ok(Some((path, config)));
            }
        }
        Ok(None)
    }
}

pub(crate) fn github_host(profile: &Profile) -> Result<String> {
    match profile.account_profile()?.config.github {
        Some(GithubAuth::Gh { user: _, host }) => Ok(host),
        None => bail!("profile '{}' is not signed in to GitHub", profile.name),
    }
}

/// A linked tracker's settings, or a list of the issues in all other repositories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpenRuns {
    Linked(PathBuf),
    Other(PathBuf),
}

impl OpenRuns {
    pub(super) fn load_other(path: &Path) -> Result<Vec<TrackerConfig>> {
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// `expected`'s repository's [`TrackerConfig::open_runs`] and
    /// [`TrackerConfig::accepted_reopens`].
    pub(super) fn load(
        &self,
        expected: &TrackerConfig,
    ) -> Result<(Vec<u64>, BTreeMap<u64, String>)> {
        let found = match self {
            Self::Linked(path) => {
                TrackerConfig::load(path)?.filter(|config| config.same_repo(expected))
            }
            Self::Other(path) => Self::load_other(path)?
                .into_iter()
                .find(|config| config.same_repo(expected)),
        };
        Ok(found
            .map(|config| (config.open_runs, config.accepted_reopens))
            .unwrap_or_default())
    }

    /// Saves what `update` makes of what [`Self::load`] answers, if it says it changed it. The
    /// reopens of the run issues it removed go too.
    pub(super) fn update(
        &self,
        expected: &TrackerConfig,
        update: impl FnOnce(&mut Vec<u64>, &mut BTreeMap<u64, String>) -> bool,
    ) -> Result<()> {
        let update = |numbers: &mut Vec<u64>, reopens: &mut BTreeMap<u64, String>| {
            let changed = update(numbers, reopens);
            reopens.retain(|number, _| numbers.contains(number));
            changed
        };
        match self {
            Self::Linked(path) => {
                let _lock = FileLock::acquire(path)?;
                if let Some(mut config) =
                    TrackerConfig::load(path)?.filter(|config| config.same_repo(expected))
                    && update(&mut config.open_runs, &mut config.accepted_reopens)
                {
                    config.save(path)?;
                }
            }
            Self::Other(path) => {
                let _lock = FileLock::acquire(path)?;
                let mut configs = Self::load_other(path)?;
                if let Some(index) = configs.iter().position(|config| config.same_repo(expected)) {
                    let config = &mut configs[index];
                    if !update(&mut config.open_runs, &mut config.accepted_reopens) {
                        return Ok(());
                    }
                    if configs[index].open_runs.is_empty() {
                        configs.remove(index);
                    }
                } else {
                    let (mut open_runs, mut accepted_reopens) = Default::default();
                    if !update(&mut open_runs, &mut accepted_reopens) || open_runs.is_empty() {
                        return Ok(());
                    }
                    configs.push(TrackerConfig {
                        repo: expected.repo.clone(),
                        host: expected.host.clone(),
                        open_runs,
                        accepted_reopens,
                        project: None,
                        hide_plan_details: false,
                        new_issues: NewIssues::default(),
                    });
                }
                write_atomic(path, &serde_json::to_vec_pretty(&configs)?)?;
            }
        }
        Ok(())
    }
}

/// A profile's tracker: where its plan runs are tracked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerConfig {
    /// `owner/repo` the issues go to.
    pub repo: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRef>,
    /// Issues of runs that passed, left open while some of their sub-issues are
    /// (waiting for pull requests, or other work); closed by [`Tracker::settle`] once
    /// all their sub-issues are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_runs: Vec<u64>,
    /// The event that last reopened each of `open_runs` before it was kept there, such as the
    /// run reopening it as it started: one reopened after that is a person's again, and stays
    /// open.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub accepted_reopens: BTreeMap<u64, String>,
    /// Keeps the steps' instructions and the plan's text out of a run's plan record on
    /// GitHub (`proofkin tracker link … --plan-details off`), leaving its table and
    /// statuses.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_plan_details: bool,
    /// Which issues filed in the repository go on the board as to do at each look, and how
    /// far the last look got (`proofkin tracker link … --new-issues`).
    #[serde(default, skip_serializing_if = "NewIssues::is_default")]
    pub new_issues: NewIssues,
}

/// A GitHub Project (Projects v2) by its owner and number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    /// The user or organization that owns it.
    pub owner: String,
    pub number: u64,
}

impl TrackerConfig {
    /// The repository whose issues they are, on its host.
    pub(crate) fn repository(&self) -> crate::repo_account::RepoRef {
        crate::repo_account::RepoRef {
            host: self.host.to_ascii_lowercase(),
            slug: self.repo.clone(),
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    pub(super) fn same_repo(&self, other: &Self) -> bool {
        self.host == other.host && self.repo.eq_ignore_ascii_case(&other.repo)
    }

    /// GitHub's API on its host with the account it acts with (see
    /// [`super::mapping::tracker_account`]): the one mapped to its repository there, else the
    /// profile's GitHub account when it is on that host. The issues of other repositories there
    /// are reached with their own accounts (see [`Api::of_repo`]).
    pub(super) async fn api(&self, profile: &Profile) -> Result<Arc<GhApi>> {
        let creds = self
            .credentials(profile, &crate::repo_account::Cli::gh())
            .await?;
        Ok(Arc::new(GhApi::new(creds).with_accounts_of(profile)))
    }

    pub async fn connect(self, profile: &Profile) -> Result<Tracker> {
        Tracker::connect(self.api(profile).await?, self).await
    }

    /// `owner/repo#n`.
    pub fn issue_ref(&self, n: u64) -> String {
        format!("{}#{n}", self.repo)
    }
}

/// `(owner, number)` of a GitHub Project from its URL
/// (`https://github.com/users/alice/projects/4`, `.../orgs/acme/projects/7`) or
/// `owner/number`.
pub fn parse_project(input: &str, host: &str) -> Result<ProjectRef> {
    let trimmed = input
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let trimmed = trimmed
        .strip_prefix(host)
        .map(|rest| rest.trim_start_matches('/'))
        .unwrap_or(trimmed);
    let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
    let (owner, number) = match parts.as_slice() {
        [kind, owner, "projects", number, ..] if matches!(*kind, "users" | "orgs") => {
            (*owner, *number)
        }
        [owner, number] => (*owner, *number),
        _ => bail!(
            "expected a project's URL, like https://{host}/users/<owner>/projects/<number>, or <owner>/<number>; got {input:?}"
        ),
    };
    let number: u64 = number
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .with_context(|| format!("{number:?} is not a project number"))?;
    if owner.is_empty()
        || !owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        bail!("{owner:?} is not a GitHub user or organization");
    }
    Ok(ProjectRef {
        owner: owner.to_owned(),
        number,
    })
}

/// Whether `r` is an issue reference a task may carry: `owner/repo#N`. Workers check
/// what peers send before it goes in a commit message.
pub fn valid_ref(r: &str) -> bool {
    let Some((repo, n)) = r.split_once('#') else {
        return false;
    };
    crate::github::valid_repo_slug(repo)
        && repo.split('/').all(|part| part.len() <= 100)
        && n.len() <= 12
        && n.bytes().all(|c| c.is_ascii_digit())
        && n.parse::<u64>().is_ok_and(|n| n > 0)
}

/// The lines a pull request into `slug` closes issues `refs` with: `Closes #N` for its
/// own repository's, `Closes owner/repo#N` for others'.
pub fn closing_lines(refs: &[String], slug: &str) -> String {
    refs.iter()
        .filter(|r| valid_ref(r))
        .map(|r| match r.split_once('#') {
            Some((repo, n)) if repo.eq_ignore_ascii_case(slug) => format!("Closes #{n}\n"),
            _ => format!("Closes {r}\n"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::testing::{Fake, config, done, evidence};
    use crate::tracker::tracking::start_with;

    #[tokio::test]
    async fn tasks_tracker_routes_task_issues_and_boards_but_not_software_plans() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "boss").unwrap();
        let tasks = TrackerConfig {
            repo: "acme/tasks".into(),
            project: Some(ProjectRef {
                owner: "alice".into(),
                number: 9,
            }),
            ..config()
        };
        let main_path = profile.tracker_path();
        let tasks_path = profile.tasks_tracker_path();
        config().save(&main_path).unwrap();
        let task = Plan::parse("kind: task\ndo @worker Write the brief").unwrap();
        assert_eq!(
            Slot::for_plan(&profile, &task).unwrap().unwrap().0,
            OpenRuns::Linked(main_path.clone())
        );
        tasks.save(&tasks_path).unwrap();

        let bug = Plan::parse("kind: bug\ndo @worker Fix the bug").unwrap();
        for (plan, expected, repo_id, board_id) in [
            (&task, &tasks_path, "R9", "P9"),
            (&bug, &main_path, "R1", "P1"),
        ] {
            let (path, config) = Slot::for_plan(&profile, plan).unwrap().unwrap();
            assert_eq!(path, OpenRuns::Linked(expected.clone()));
            let repo = config.repo.clone();
            let fake = Fake::with(&[]);
            let tracking = start_with(fake.clone(), config, plan, "r1", "boss", Some(path))
                .await
                .unwrap();
            assert_eq!(tracking.tracked.repo.as_deref(), Some(repo.as_str()));
            assert_eq!(tracking.refs.get("do"), [format!("{repo}#2")]);
            let created = fake.calls("createIssue");
            assert_eq!(created.len(), 2);
            assert!(created.iter().all(|input| input["repositoryId"] == repo_id));
            let added = fake.calls("addProjectV2ItemById");
            assert_eq!(added.len(), 2);
            assert!(added.iter().all(|input| input["projectId"] == board_id));
        }
        let off = Plan::parse("kind: task\ntrack: off\ndo @worker No issues").unwrap();
        assert!(Slot::for_plan(&profile, &off).unwrap().is_none());
    }

    #[tokio::test]
    async fn an_explicit_tracker_creates_issues_without_a_link_and_uses_the_main_board_when_linked()
    {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(dir.path(), "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        let text = "tracker: acme/tasks\ndo @worker Work on it";
        let plan = Plan::parse(text).unwrap();
        for linked in [false, true] {
            if linked {
                config().save(&profile.tracker_path()).unwrap();
            }
            let (store, config) = Slot::for_plan(&profile, &plan).unwrap().unwrap();
            assert_eq!(store, OpenRuns::Other(profile.tracker_runs_path()));
            let fake = Fake::with(&[]);
            let tracking = start_with(
                fake.clone(),
                config.clone(),
                &plan,
                "r1",
                "boss",
                Some(store.clone()),
            )
            .await
            .unwrap();
            assert_eq!(tracking.tracked.repo.as_deref(), Some("acme/tasks"));
            assert_eq!(tracking.refs.get("do"), ["acme/tasks#2"]);
            assert_eq!(tracking.tracked.board.is_some(), linked);
            let created = fake.calls("createIssue");
            assert_eq!(created.len(), 2);
            assert!(created.iter().all(|input| input["repositoryId"] == "R9"));
            let added = fake.calls("addProjectV2ItemById");
            assert_eq!(added.len(), if linked { 2 } else { 0 });
            assert!(added.iter().all(|input| input["projectId"] == "P1"));
            if !linked {
                let completed = done("worker", Some(evidence(Some("deadbeef"))));
                tracking.update("do", &completed);
                let states = BTreeMap::from([("do".to_owned(), completed)]);
                tracking
                    .finish(&RunRecord::new("boss", "id", text, &plan, &states, 0))
                    .await;
                assert_eq!(store.load(&config).unwrap().0, [1]);
                assert!(!profile.tracker_path().exists());
            }
        }
        let named = Plan::parse("track: acme/tasks#12\ndo @worker Work on it").unwrap();
        let (_, selected) = Slot::for_plan(&profile, &named).unwrap().unwrap();
        assert_eq!(selected.repo, "acme/tasks");
    }

    #[test]
    fn projects_refs_and_statuses_are_read_strictly() {
        let gh = "github.com";
        let p = |s: &str| parse_project(s, gh).map(|p| (p.owner, p.number));
        assert_eq!(
            p("https://github.com/users/mcbelton/projects/4").unwrap(),
            ("mcbelton".into(), 4)
        );
        assert_eq!(
            p("https://github.com/orgs/acme/projects/7/views/2").unwrap(),
            ("acme".into(), 7)
        );
        assert_eq!(p("acme/7").unwrap(), ("acme".into(), 7));
        for bad in [
            "https://github.com/users/x/projects/0",
            "acme",
            "acme/x",
            "a b/3",
            "https://github.com/acme/app/issues/3",
        ] {
            assert!(p(bad).is_err(), "{bad}");
        }
        assert!(valid_ref("mcbelton/proofkin#24"));
        assert!(valid_ref("mcbelton/.github#24"));
        for bad in [
            "#24",
            "proofkin#24",
            "a/b#0",
            "a/b#x",
            "a/b#24\nRefs: x",
            "a/.#1",
            "a_b/b#1",
            "a/b#+1",
            "a/b c#1",
        ] {
            assert!(!valid_ref(bad), "{bad}");
        }
        assert_eq!(
            closing_lines(
                &["acme/app#3".into(), "other/lib#9".into(), "bad".into()],
                "Acme/App"
            ),
            "Closes #3\nCloses other/lib#9\n"
        );
        let field = SelectField {
            id: "f".into(),
            name: "Status".into(),
            options: vec![
                ("1".into(), "📋 Backlog".into()),
                ("2".into(), "In Progress".into()),
                ("3".into(), "✅ Done".into()),
            ],
        };
        assert_eq!(field.option(Status::Todo), Some("1"));
        // No review column: work waiting for review stays in progress.
        assert_eq!(field.option(Status::InReview), Some("2"));
        assert_eq!(field.option(Status::Done), Some("3"));
        assert_eq!(fenced("a ```b``` c"), "````text\na ```b``` c\n````");
    }
}
