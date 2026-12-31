//! Azure Boards as a run's tracker (#1891): what the GitHub tracker does with a repository's
//! issues, done with an Azure DevOps project's work items. A plan names the project with
//! `tracker: ado:<organization>/<project>`, or the profile's tracker link names it (`proofkin
//! tracker link ado:<organization>/<project>`, or Settings; see [`BoardsLink`]). Then:
//!
//! - the run gets a work item of the project's backlog type, the process's own (User Story,
//!   Product Backlog Item, Issue or Requirement: its requirement category's default type)
//!   unless the link names another, titled and described as the run's GitHub issue is, and each
//!   step a Task under it;
//! - a Task's state follows its step, picked by the type's state categories so every process
//!   works: its first Proposed state (New, To Do) until the step runs, its first In Progress
//!   state (Active, In Progress, Doing) while it runs and while its work waits for a pull
//!   request, and its first Completed state (Closed, Done) once it is done with nothing to
//!   merge, or the pull request with its work merged. A failed, skipped or cancelled step's Task
//!   goes back to its Proposed state, as its sub-issue goes back to do on GitHub. Each change is
//!   commented on the Task, as on the step's sub-issue, and what may hold Microsoft 365 content
//!   stays off Azure Boards as it stays off GitHub (see [`holds_m365`]);
//! - when the run ends, its work item gets a comment with the run's verdict, claims, steps and
//!   links, and is resolved (its type's Resolved state where it has one, else its Completed
//!   state) once the run passed and every Task is closed, as a run's GitHub issue closes once
//!   its sub-issues are; while some still wait for pull requests it stays in progress, and a
//!   run that failed sends it back to its Proposed state;
//! - a plan that names an existing work item (`track: ado:<organization>/<project>#N`) works on
//!   it as `track: owner/repo#N` works on a GitHub issue: the run makes no work item of its own,
//!   and puts its Tasks under that one, which says which run works on it when the run starts,
//!   and gets the run's summary when it ends. It keeps its state, title and description: it may
//!   hold other work. The plan drafter reads its title, description, acceptance criteria and
//!   discussion (see [`work_item_for_draft`]);
//! - once such a run ended without finishing and the work item its plan names is closed, in a
//!   Completed or Removed state, the open Tasks the run made go to their Removed state, or to
//!   their Completed state in a process without one, and that work item says why (see
//!   [`super::closed_work`]);
//! - a pull request step's pull request links the step's Task, else the run's work item: on
//!   Azure Repos the step links it with the account of the pull request's repository, so a branch
//!   policy that checks for linked work items passes (see [`link_pull_request`]), and on GitHub
//!   its description names it (`AB#N`) for the Azure Boards app to link.
//!
//! Everything goes through the Azure CLI, `az boards work-item` and `az devops invoke` for the
//! process's types and states, and a work item's comments, with the account of a repository
//! connected in that project (see [`crate::repo_account`]): it needs Work Items (Read & write)
//! there. Without it, starting the run's tracking fails, saying which permission the account
//! lacks in which project, and the run goes on untracked. What Proofkin writes there goes to az
//! in files, never on its command line, as for Azure Repos. A run only changes the work items
//! it made, its own and its Tasks, and the one its plan names, under which it puts its Tasks
//! and in whose discussion it comments; a pull request step links its pull request to one of
//! them, and changes nothing else there.

use super::*;
use crate::azure_repos::AzFiles;
use crate::repo_account::{
    AZURE_HOST, Cli, Connected, OsCredentialStore, RepoAccount, RepoAccounts, RepoHost, RepoRef,
    percent_encode,
};

mod closing;
mod following;
mod pull_links;
mod text;

pub(super) use closing::Look;
pub(super) use following::{resume, start};
pub(crate) use pull_links::link_pull_request;
pub(crate) use text::for_draft as work_item_text;

/// How a plan's `tracker:` and a tracker link name an Azure DevOps project, before
/// `<organization>/<project>`.
pub const BOARDS_PREFIX: &str = "ado:";

/// The REST API version of the calls through `az devops invoke`: Azure DevOps serves a work
/// item type's states, and its categories, as a preview.
const API_VERSION: &str = "7.1-preview";

/// The category whose default type is a process's backlog type.
const REQUIREMENTS: &str = "Microsoft.RequirementCategory";

/// The type of a step's work item, in every process.
const TASK: &str = "Task";

/// The most characters Azure Boards takes in a title.
const MAX_TITLE: usize = 255;

/// Whether `text` names an Azure DevOps project (`ado:…`) rather than a GitHub repository.
pub fn names_boards(text: &str) -> bool {
    text.trim_start()
        .get(..BOARDS_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(BOARDS_PREFIX))
}

/// Whether `url` is a work item's web page in Azure Boards (see [`BoardsProject::item_url`]):
/// a run tracked there links its work item and its Tasks so, where a run tracked on GitHub
/// links issues.
pub fn is_work_item_url(url: &str) -> bool {
    url.contains("/_workitems/edit/")
}

/// Where a work item is, `(host, organization/project, id)` in lower case, as its web page's
/// address says (see [`BoardsProject::item_url`]).
pub(super) fn place(item: &IssueRef) -> Option<superseding::Place> {
    let (project, id) = item
        .url
        .strip_prefix("https://")?
        .split_once("/_workitems/edit/")?;
    let (host, project) = project.split_once('/')?;
    (id == item.number.to_string()).then(|| {
        (
            host.to_ascii_lowercase(),
            project.to_ascii_lowercase(),
            item.number,
        )
    })
}

/// Whether the work item `tracked`'s run was tracked on in Azure Boards is the one `plan` names
/// (`track: ado:…#N`), rather than one the run made.
pub(super) fn names_work_item_of(plan: &Plan, tracked: &TrackedRun) -> bool {
    let (Some(named), Some(repo), Some(item)) =
        (plan.run_work_item(), &tracked.repo, &tracked.issue)
    else {
        return false;
    };
    named.id == item.number
        && BoardsProject::parse(&named.project)
            .is_ok_and(|named| BoardsProject::parse(repo).is_ok_and(|p| p.same(&named)))
}

/// An Azure DevOps project whose Azure Boards track runs: `ado:<organization>/<project>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardsProject {
    pub organization: String,
    pub project: String,
}

impl BoardsProject {
    /// The project `text` names: `ado:<organization>/<project>`.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        let form = || format!("{text:?} isn't ado:<organization>/<project>");
        if !names_boards(text) {
            bail!(form());
        }
        let (organization, project) = text[BOARDS_PREFIX.len()..]
            .trim_start()
            .split_once('/')
            .with_context(form)?;
        crate::repo_account::check_azure_project(organization, project).with_context(form)?;
        Ok(Self {
            organization: organization.to_owned(),
            project: project.to_owned(),
        })
    }

    /// Whether it is `other`, whatever their case.
    pub fn same(&self, other: &Self) -> bool {
        self.organization.eq_ignore_ascii_case(&other.organization)
            && self.project.eq_ignore_ascii_case(&other.project)
    }

    /// `<organization>/<project>`, as messages name it.
    pub fn name(&self) -> String {
        format!("{}/{}", self.organization, self.project)
    }

    /// The organization's URL, as `az --organization` takes it.
    pub fn organization_url(&self) -> String {
        format!("https://{AZURE_HOST}/{}", self.organization)
    }

    /// Its Azure Boards' web page.
    pub fn url(&self) -> String {
        format!(
            "{}/{}/_boards",
            self.organization_url(),
            percent_encode(&self.project)
        )
    }

    /// The web page of its work item `id`.
    pub fn item_url(&self, id: u64) -> String {
        format!(
            "{}/{}/_workitems/edit/{id}",
            self.organization_url(),
            percent_encode(&self.project)
        )
    }

    /// Whether connected repository `repo` is one of its repositories.
    pub(super) fn holds(&self, repo: &RepoRef) -> bool {
        let mut parts = repo.slug.split('/');
        repo.host_kind() == RepoHost::AzureRepos
            && parts
                .next()
                .is_some_and(|org| org.eq_ignore_ascii_case(&self.organization))
            && parts
                .next()
                .is_some_and(|project| project.eq_ignore_ascii_case(&self.project))
    }
}

impl std::fmt::Display for BoardsProject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{BOARDS_PREFIX}{}/{}", self.organization, self.project)
    }
}

/// A tracker link set to an Azure DevOps project (`proofkin tracker link ado:…`, or Settings):
/// the profile's runs, or its task plans' (see [`Slot`]), are tracked in its Azure Boards. A
/// slot links a GitHub repository or an Azure DevOps project, never both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardsLink {
    #[serde(flatten)]
    pub project: BoardsProject,
    /// The type of a run's work item; none: the process's backlog type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_item_type: Option<String>,
    /// Keeps the steps' instructions off Azure Boards (`--plan-details off`), as off GitHub:
    /// the Tasks are titled by their steps' names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_plan_details: bool,
}

impl BoardsLink {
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

    fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    /// What it says, with the account its runs' work items are made with (`login`) and their
    /// type (`kind`), when they were found.
    fn info(&self, login: Option<&str>, kind: Option<&str>) -> BoardsInfo {
        BoardsInfo {
            kind: "azure-boards",
            repo: self.project.to_string(),
            organization: self.project.organization.clone(),
            project: self.project.project.clone(),
            repo_url: self.project.url(),
            login: login.map(str::to_owned),
            work_item_type: kind
                .map(str::to_owned)
                .or_else(|| self.work_item_type.clone()),
            process_type: self.work_item_type.is_none(),
            hide_plan_details: self.hide_plan_details,
        }
    }
}

/// What a profile's Azure Boards link says, for its status (`tracker status`, and Settings'
/// `GET /api/tracker`), beside what a GitHub tracker's says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BoardsInfo {
    /// `azure-boards`.
    pub kind: &'static str,
    /// `ado:<organization>/<project>`, as a plan's `tracker:` names it.
    pub repo: String,
    pub organization: String,
    pub project: String,
    /// The project's Azure Boards' web page.
    pub repo_url: String,
    /// The account its runs' work items are made with, once found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// The type of a run's work item: the link's, else the process's backlog type once read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_type: Option<String>,
    /// Whether that type is the process's own rather than the link's.
    pub process_type: bool,
    pub hide_plan_details: bool,
}

/// The Azure DevOps project `profile`'s `slot` is linked to, if it is (see [`BoardsLink`]).
pub fn boards_link(profile: &Profile, slot: Slot) -> Result<Option<BoardsLink>> {
    BoardsLink::load(&slot.boards_path(profile))
}

/// A tracker link to an Azure DevOps project, checked (see [`prepare_boards_link`]): what it
/// says, and what checking it found.
#[derive(Debug, Clone)]
pub struct LinkedBoards {
    pub link: BoardsLink,
    pub info: BoardsInfo,
}

/// Checks a tracker link to Azure DevOps project `project` (`ado:<organization>/<project>`)
/// before it is kept: `profile` has an account for the project (that of a repository connected
/// there), which can read its work items, and its runs' work items can be of type
/// `work_item_type` (by default the process's backlog type), with Tasks under them.
pub async fn prepare_boards_link(
    profile: &Profile,
    project: &str,
    work_item_type: Option<&str>,
) -> Result<LinkedBoards> {
    let project = BoardsProject::parse(project)?;
    let work_item_type = work_item_type
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(str::to_owned);
    if let Some(kind) = &work_item_type {
        check_type(kind)?;
    }
    let boards = Boards::connect(profile, &project, None).await?;
    let kind = match &work_item_type {
        Some(kind) => kind.clone(),
        None => boards.backlog_type().await?,
    };
    boards.states(&kind).await?;
    boards.states(TASK).await?;
    let link = BoardsLink {
        project,
        work_item_type,
        hide_plan_details: false,
    };
    let info = link.info(Some(&boards.who), Some(&kind));
    Ok(LinkedBoards { link, info })
}

impl LinkedBoards {
    /// Keeps it as `profile`'s `slot`'s tracker link, in place of the one the slot had. The
    /// run issues a GitHub repository it linked left open still close once their sub-issues do
    /// (see [`settle_other`]). Whether the steps' instructions stay off is kept, unless
    /// `plan_details` says.
    pub fn save(
        &mut self,
        profile: &Profile,
        slot: Slot,
        plan_details: Option<bool>,
    ) -> Result<()> {
        let github = slot.path(profile);
        let _lock = FileLock::acquire(&github)?;
        let path = slot.boards_path(profile);
        let old = TrackerConfig::load(&github)?;
        let hidden = match (BoardsLink::load(&path)?, &old) {
            (Some(link), _) => link.hide_plan_details,
            (None, Some(config)) => config.hide_plan_details,
            (None, None) => false,
        };
        self.link.hide_plan_details = plan_details.map_or(hidden, |shown| !shown);
        self.info.hide_plan_details = self.link.hide_plan_details;
        if let Some(old) = old.filter(|config| !config.open_runs.is_empty()) {
            OpenRuns::Other(profile.tracker_runs_path()).update(&old, |numbers, reopens| {
                reopens.extend(old.accepted_reopens.clone());
                let before = numbers.len();
                for number in &old.open_runs {
                    if !numbers.contains(number) {
                        numbers.push(*number);
                    }
                }
                numbers.len() != before
            })?;
        }
        self.link.save(&path)?;
        linking::remove_link(&github)?;
        Ok(())
    }
}

/// `profile`'s `slot`'s Azure Boards link, if it has one, with what checking it found now:
/// its account and the type of its runs' work items, or why its account can't reach them.
pub async fn boards_status(
    profile: &Profile,
    slot: Slot,
) -> Result<Option<(BoardsInfo, Option<String>)>> {
    let Some(link) = boards_link(profile, slot)? else {
        return Ok(None);
    };
    let checked = async {
        let boards = Boards::connect(profile, &link.project, None).await?;
        let kind = match &link.work_item_type {
            Some(kind) => kind.clone(),
            None => boards.backlog_type().await?,
        };
        anyhow::Ok((boards.who, kind))
    }
    .await;
    Ok(Some(match checked {
        Ok((who, kind)) => (link.info(Some(&who), Some(&kind)), None),
        Err(e) => (link.info(None, None), Some(format!("{e:#}"))),
    }))
}

/// The Azure Boards link that tracks `plan`'s run, if Azure Boards track it: the project its
/// `tracker:` names, or that of the work item its `track:` names (`ado:…#N`), with the settings
/// of a link to that project if the profile has one (else the main tracker's plan details), or
/// else the link of the slot that would track it, as a GitHub tracker link would (see
/// [`Slot::defaults`]). None for `track: off`, and for a run tracked on GitHub: one whose plan
/// names a GitHub repository (`tracker: owner/repo`, `track: owner/repo#N`), or that a GitHub
/// tracker link tracks.
pub(super) fn for_plan(profile: &Profile, plan: &Plan) -> Result<Option<BoardsLink>> {
    for_run(profile, plan, &WorkRepos::default())
}

/// [`for_plan`] for a run that works in `repos`: when the plan names no tracker, the Azure Boards
/// its project (see [`super::mapping::of_project`]) or the one repository it works in (see
/// [`super::mapping`]) is tracked in, else the linked slot's, for a run that works in no one
/// repository or in one on Azure Repos.
pub(super) fn for_run(
    profile: &Profile,
    plan: &Plan,
    repos: &WorkRepos,
) -> Result<Option<BoardsLink>> {
    if plan.track == Some(Track::Off) {
        return Ok(None);
    }
    if let Some(named) = plan.boards_tracker() {
        return named_link(profile, BoardsProject::parse(named)?, plan.kind).map(Some);
    }
    if plan.tracking_repo().is_some() {
        return Ok(None);
    }
    match super::mapping::of_run(profile, plan, repos)? {
        Some(super::mapping::Mapped::Boards { project, .. }) => {
            return named_link(profile, project, plan.kind).map(Some);
        }
        Some(_) => return Ok(None),
        None => {}
    }
    if repos
        .one()
        .is_some_and(|work| work.host_kind() != RepoHost::AzureRepos)
    {
        return Ok(None);
    }
    for slot in Slot::defaults(plan.kind) {
        if let Some(link) = boards_link(profile, *slot)? {
            return Ok(Some(link));
        }
        if slot.path(profile).is_file() {
            return Ok(None);
        }
    }
    Ok(None)
}

/// Who can read Azure DevOps project `project` (its visibility, as `az devops project show`
/// says it), with the account [`connected_in`] picks for `repo`: the privacy guard compares it
/// with the repositories a run works in (see [`super::guard`]).
pub(super) async fn readers_of(
    profile: &Profile,
    project: &BoardsProject,
    repo: Option<&RepoRef>,
) -> Result<super::guard::Readers> {
    let boards = Boards::connect(profile, project, repo).await?;
    let name = format!("--project={}", project.project);
    let shown = boards
        .az(&[
            "devops",
            "project",
            "show",
            &name,
            &boards.organization(),
            "--output",
            "json",
        ])
        .await
        .map_err(|e| boards.refused(Need::Read, e))?;
    let visibility = shown["visibility"].as_str().unwrap_or_default();
    super::guard::Readers::of_azure(visibility).with_context(|| {
        format!(
            "Azure DevOps didn't say who can read project {} (visibility {visibility:?})",
            project.name()
        )
    })
}

/// The link of a plan of `kind` that names `project`: the profile's link to it if it has one
/// (the tasks tracker's first for a task), else one with the process's backlog type and the
/// main tracker's setting for plan details.
fn named_link(profile: &Profile, project: BoardsProject, kind: Option<Kind>) -> Result<BoardsLink> {
    for slot in Slot::preferred(kind).ordered() {
        if let Some(link) = boards_link(profile, slot)?.filter(|l| l.project.same(&project)) {
            return Ok(link);
        }
    }
    let hide_plan_details = match boards_link(profile, Slot::Main)? {
        Some(main) => main.hide_plan_details,
        None => TrackerConfig::load(&Slot::Main.path(profile))?
            .is_some_and(|main| main.hide_plan_details),
    };
    Ok(BoardsLink {
        project,
        work_item_type: None,
        hide_plan_details,
    })
}

/// What the plan drafter reads of work item `item` (`ado:<organization>/<project>#N`, #1891)
/// with the account of a repository `profile`'s owner connected in its project: its title,
/// description, acceptance criteria and discussion, as plain text (see [`text::for_draft`]).
/// Without Work Items (Read) there, it says which permission the account lacks. It changes
/// nothing.
pub async fn work_item_for_draft(profile: &Profile, item: &NamedWorkItem) -> Result<IssueForDraft> {
    let project = BoardsProject::parse(&item.project)?;
    Boards::connect(profile, &project, None)
        .await?
        .for_draft(item.id)
        .await
}

/// Checks the name of a work item type a link gives: what Azure Boards allows in one, and
/// nothing az would read as an option.
fn check_type(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.chars().count() <= 128
        && !name.starts_with(['-', ' '])
        && !name.ends_with(' ')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'));
    if !ok {
        bail!("{name:?} isn't the name of a work item type");
    }
    Ok(())
}

/// What an account may need to do with a project's work items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    Read,
    Write,
}

/// Whether az's error `e` says Azure DevOps refused the account: it isn't authorized, or
/// lacks a permission.
fn permission_refused(e: &anyhow::Error) -> bool {
    let said = format!("{e:#}").to_ascii_lowercase();
    [
        "tf400813",
        "tf237111",
        "tf401232",
        "not authorized",
        "unauthorized",
        "permission",
        "access denied",
        "forbidden",
    ]
    .iter()
    .any(|word| said.contains(word))
}

/// A work item the run made: its ID and its state, as Azure Boards answered.
#[derive(Debug, Clone)]
struct Made {
    id: u64,
    state: Option<String>,
}

/// An Azure DevOps project's Azure Boards, reached through az with the account of a
/// repository connected in the project.
pub(super) struct Boards {
    project: BoardsProject,
    account: RepoAccount,
    token: String,
    cli: Cli,
    /// The account, as messages name it.
    who: String,
}

/// The repository in `project` that `owner` connected whose account reaches the project's Azure
/// Boards: `repo` when it was connected, else the first.
pub(super) fn connected_in(
    owner: &Profile,
    project: &BoardsProject,
    repo: Option<&RepoRef>,
) -> Result<Connected> {
    let mut held = RepoAccounts::load(&owner.dir)?.accounts;
    held.retain(|connected| project.holds(&connected.repo));
    let own = repo.and_then(|repo| {
        held.iter()
            .position(|connected| super::mapping::same_repo(&connected.repo, repo))
    });
    held.into_iter()
        .nth(own.unwrap_or_default())
        .with_context(|| {
            format!(
                "no repository of Azure DevOps project {} is connected on profile '{}', so \
                 no account can reach its Azure Boards: connect one of its repositories \
                 (Connect a repository, or proofkin repo connect) with an account that has \
                 Work Items (Read & write) in the project",
                project.name(),
                owner.name
            )
        })
}

impl Boards {
    /// `project`'s Azure Boards, with the account [`connected_in`] picks for `repo` (see
    /// [`crate::repo_account`]).
    async fn connect(
        profile: &Profile,
        project: &BoardsProject,
        repo: Option<&RepoRef>,
    ) -> Result<Self> {
        let owner = profile.account_profile()?;
        let connected = connected_in(&owner, project, repo)?;
        let cli = Cli::az();
        let store = OsCredentialStore::new(owner);
        let token =
            crate::repo_account::token(&connected.repo, &connected.account, &store, &cli).await?;
        Ok(Self::with(
            project.clone(),
            &connected.repo,
            connected.account,
            token,
            cli,
        ))
    }

    fn with(
        project: BoardsProject,
        repo: &RepoRef,
        account: RepoAccount,
        token: String,
        cli: Cli,
    ) -> Self {
        Self {
            who: account.describe(repo),
            project,
            account,
            token,
            cli,
        }
    }

    /// The plan's owner, as an approval's `you` or `me` is named on the project's work items:
    /// the account's user, or the owner when it is a token.
    fn owner(&self) -> String {
        match &self.account {
            RepoAccount::AzLogin { user } | RepoAccount::GhAuth { user } => user.clone(),
            RepoAccount::AzureToken | RepoAccount::GithubToken => "the plan's owner".to_owned(),
        }
    }

    /// `e`, from az, said plainly when Azure DevOps refused the account what `need` needs:
    /// which permission it lacks, in which project.
    fn refused(&self, need: Need, e: anyhow::Error) -> anyhow::Error {
        if !permission_refused(&e) {
            return e;
        }
        let (cannot, permission, node) = match need {
            Need::Read => (
                "can't read work items",
                "Work Items (Read)",
                "View work items in this node",
            ),
            Need::Write => (
                "can't create or change work items",
                "Work Items (Read & write)",
                "Edit work items in this node",
            ),
        };
        anyhow!(
            "{} {cannot} in Azure DevOps project {}: it lacks the {permission} permission there \
             ({node}, on the project's area path; a token needs the {permission} scope). Azure \
             DevOps said: {e:#}",
            self.who,
            self.project.name()
        )
    }

    /// `e`, from az showing work item `id`, said plainly. Azure DevOps answers alike for a work
    /// item that doesn't exist and for one the account can't read (TF401232), so that refusal
    /// says both; another as [`Self::refused`] says it.
    fn unreadable(&self, id: u64, e: anyhow::Error) -> anyhow::Error {
        if !format!("{e:#}").to_ascii_lowercase().contains("tf401232") {
            return self.refused(Need::Read, e);
        }
        anyhow!(
            "there's no work item {id} in Azure DevOps project {}, or {} can't read it: reading \
             it needs the Work Items (Read) permission there (View work items in this node, on \
             its area path; a token needs the Work Items (Read) scope). Azure DevOps said: {e:#}",
            self.project.name(),
            self.who
        )
    }

    async fn az(&self, args: &[&str]) -> Result<Value> {
        crate::azure_repos::az_json(&self.cli, &self.account, &self.token, args).await
    }

    fn organization(&self) -> String {
        format!("--organization={}", self.project.organization_url())
    }

    /// What Azure Boards' work item tracking REST API answers a GET of `resource` at `route`
    /// (the project is added), through `az devops invoke`.
    async fn read(&self, resource: &str, route: &[(&str, &str)]) -> Result<Value> {
        self.read_with(resource, route, &[]).await
    }

    /// [`Self::read`], with the query parameters `query`.
    async fn read_with(
        &self,
        resource: &str,
        route: &[(&str, &str)],
        query: &[(&str, &str)],
    ) -> Result<Value> {
        let mut args: Vec<String> = [
            "devops",
            "invoke",
            "--area",
            "wit",
            "--resource",
            resource,
            "--api-version",
            API_VERSION,
            "--http-method",
            "GET",
            "--output",
            "json",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(self.organization());
        args.push("--route-parameters".to_owned());
        args.push(format!("project={}", self.project.project));
        args.extend(route.iter().map(|(name, value)| format!("{name}={value}")));
        if !query.is_empty() {
            args.push("--query-parameters".to_owned());
            args.extend(query.iter().map(|(name, value)| format!("{name}={value}")));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.az(&args)
            .await
            .map_err(|e| self.refused(Need::Read, e))
    }

    /// The process's backlog type: the default type of its requirement category (User Story,
    /// Product Backlog Item, Issue or Requirement).
    async fn backlog_type(&self) -> Result<String> {
        let category = self
            .read("workItemTypeCategories", &[("category", REQUIREMENTS)])
            .await?;
        let name = category["defaultWorkItemType"]["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .with_context(|| {
                format!(
                    "Azure DevOps project {} has no backlog work item type",
                    self.project.name()
                )
            })?;
        check_type(name)?;
        Ok(name.to_owned())
    }

    /// The states of work item type `kind`, by category.
    async fn states(&self, kind: &str) -> Result<States> {
        let answer = self.read("workItemTypeStates", &[("type", kind)]).await?;
        States::of(&answer).with_context(|| {
            format!(
                "the work item type {kind} of Azure DevOps project {}",
                self.project.name()
            )
        })
    }

    /// Makes a work item of type `kind` titled `title`, described by `description` (HTML).
    async fn create(&self, kind: &str, title: &str, description: &str) -> Result<Made> {
        let files = AzFiles::new()?;
        let kind = format!("--type={kind}");
        let title = format!("--title=@{}", files.write("title.txt", title)?.display());
        let description = format!(
            "--description=@{}",
            files.write("description.html", description)?.display()
        );
        let project = format!("--project={}", self.project.project);
        let made = self
            .az(&[
                "boards",
                "work-item",
                "create",
                &kind,
                &title,
                &description,
                &self.organization(),
                &project,
                "--output",
                "json",
            ])
            .await
            .map_err(|e| self.refused(Need::Write, e))?;
        let id = made["id"]
            .as_u64()
            .filter(|id| *id > 0)
            .context("az boards work-item create answered no work item")?;
        Ok(Made {
            id,
            state: made["fields"]["System.State"].as_str().map(str::to_owned),
        })
    }

    /// Changes work item `id` (one the run made): its state, and a comment (HTML) in its
    /// discussion.
    async fn update(&self, id: u64, state: Option<&str>, comment: Option<&str>) -> Result<()> {
        let files = AzFiles::new()?;
        let mut args = vec![
            "boards".to_owned(),
            "work-item".to_owned(),
            "update".to_owned(),
            format!("--id={id}"),
        ];
        if let Some(state) = state {
            args.push(format!("--state={state}"));
        }
        if let Some(comment) = comment {
            let path = files.write("comment.html", comment)?;
            args.push(format!("--discussion=@{}", path.display()));
        }
        args.extend([
            self.organization(),
            "--output".to_owned(),
            "json".to_owned(),
        ]);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.az(&args)
            .await
            .map(drop)
            .map_err(|e| self.refused(Need::Write, e))
    }

    /// Puts work items `children` (the run's Tasks) under work item `parent` (the run's).
    async fn add_children(&self, parent: u64, children: &[u64]) -> Result<()> {
        let id = format!("--id={parent}");
        let targets: Vec<String> = children.iter().map(u64::to_string).collect();
        let targets = format!("--target-id={}", targets.join(","));
        self.az(&[
            "boards",
            "work-item",
            "relation",
            "add",
            &id,
            "--relation-type",
            "child",
            &targets,
            &self.organization(),
            "--output",
            "json",
        ])
        .await
        .map(drop)
        .map_err(|e| self.refused(Need::Write, e))
    }

    /// Work item `id` as az shows it: its fields, and the format of its multi-line fields. A
    /// work item's ID is the organization's, so one of another project is refused: a run
    /// reads and changes only the project's. One az can't show is refused as
    /// [`Self::unreadable`] says.
    async fn shown(&self, id: u64) -> Result<Value> {
        let id_arg = format!("--id={id}");
        let shown = self
            .az(&[
                "boards",
                "work-item",
                "show",
                &id_arg,
                &self.organization(),
                "--output",
                "json",
            ])
            .await
            .map_err(|e| self.unreadable(id, e))?;
        let project = shown["fields"]["System.TeamProject"]
            .as_str()
            .unwrap_or_default();
        if !project.eq_ignore_ascii_case(&self.project.project) {
            bail!(
                "work item {id} isn't in Azure DevOps project {}",
                self.project.name()
            );
        }
        Ok(shown)
    }

    /// Work item `id`'s type and state.
    async fn show(&self, id: u64) -> Result<(String, Option<String>)> {
        let shown = self.shown(id).await?;
        let fields = &shown["fields"];
        let kind = fields["System.WorkItemType"]
            .as_str()
            .filter(|kind| check_type(kind).is_ok())
            .with_context(|| format!("work item {id} has no type"))?;
        Ok((
            kind.to_owned(),
            fields["System.State"].as_str().map(str::to_owned),
        ))
    }

    /// The comments in work item `id`'s discussion, oldest first, as Azure Boards gives their
    /// first page, and how many it has in all.
    async fn comments(&self, id: u64) -> Result<(Vec<Value>, usize)> {
        let id = id.to_string();
        let mut answer = self.read("comments", &[("workItemId", &id)]).await?;
        let mut comments = match answer["comments"].take() {
            Value::Array(comments) => comments,
            _ => Vec::new(),
        };
        comments.sort_by_key(|comment| comment["id"].as_u64().unwrap_or_default());
        let total = answer["totalCount"]
            .as_u64()
            .and_then(|total| usize::try_from(total).ok())
            .unwrap_or_default()
            .max(comments.len());
        Ok((comments, total))
    }

    /// What the plan drafter reads of work item `id` (see [`text::for_draft`]): its title,
    /// description, acceptance criteria and discussion. It needs Work Items (Read), and
    /// changes nothing.
    async fn for_draft(&self, id: u64) -> Result<IssueForDraft> {
        let shown = self.shown(id).await?;
        let (comments, total) = self.comments(id).await?;
        Ok(IssueForDraft {
            text: text::for_draft(&self.project, id, &shown, &comments, total),
            parent: None,
            labels: Vec::new(),
        })
    }
}

/// A work item type's states by category, as its process names them: the first of each
/// category, in the type's order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct States {
    /// Not started: New, To Do, Proposed.
    proposed: String,
    /// Being worked on: Active, In Progress, Doing, Committed.
    in_progress: String,
    /// Done, waiting to be verified, where the type has it: Resolved.
    resolved: Option<String>,
    /// Done: Closed, Done.
    completed: String,
    /// Won't be done, where the type has it: Removed.
    removed: Option<String>,
}

impl States {
    /// From the states Azure Boards lists (`{"value": [{"name", "category"}]}`).
    fn of(answer: &Value) -> Result<Self> {
        let listed = answer["value"]
            .as_array()
            .context("Azure DevOps listed no states")?;
        let first = |category: &str| {
            listed
                .iter()
                .filter(|state| state["category"].as_str() == Some(category))
                .find_map(|state| state["name"].as_str().map(str::trim))
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        };
        let needed = |category: &str, named: &str| {
            first(category).with_context(|| {
                format!(
                    "it has no {named} state: Proofkin needs one in each of the Proposed, In \
                     Progress and Completed categories"
                )
            })
        };
        Ok(Self {
            proposed: needed("Proposed", "Proposed")?,
            in_progress: needed("InProgress", "In Progress")?,
            resolved: first("Resolved"),
            completed: needed("Completed", "Completed")?,
            removed: first("Removed"),
        })
    }

    /// The state a run's work item is resolved to: Resolved where the type has it, else its
    /// Completed state.
    fn resolved(&self) -> &str {
        self.resolved.as_deref().unwrap_or(&self.completed)
    }
}

#[cfg(test)]
mod tests;
