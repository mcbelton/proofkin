use super::cached::{self, Cached};
use super::*;

mod suggest;
pub(super) use suggest::{Suggestions, last_suggestions, tracker_suggest};

/// How long what `GET /api/github` found with the GitHub CLI and git is answered before a
/// request refreshes it.
const GITHUB_MAX_AGE: Duration = Duration::from_secs(30);
/// How long what `GET /api/tracker` found on the trackers is answered before a request
/// refreshes it.
const TRACKER_MAX_AGE: Duration = Duration::from_secs(30);

/// What `GET /api/github` needs slow work for (#3180): the GitHub CLI's accounts
/// (`gh auth status`), and each linked repository's task branches (git), by its clone's path.
#[derive(Clone, PartialEq)]
pub(super) struct GithubFound {
    accounts: Value,
    branches: BTreeMap<PathBuf, Value>,
}

/// Works [`GithubFound`] out for `profile`, on a refresh's blocking thread.
fn github_found(profile: &Profile) -> GithubFound {
    use crate::github::{RepoStore, task_branches};
    let repos = RepoStore::load(&profile.repos_path())
        .map(|store| store.repos)
        .unwrap_or_default();
    let branches = cached::block_on(async {
        let mut found = BTreeMap::new();
        for repo in repos {
            let branches = task_branches(&repo).await.unwrap_or_default();
            found.insert(repo.path, json!(branches));
        }
        found
    });
    GithubFound {
        accounts: json!(kept_gh_accounts()),
        branches,
    }
}

/// The GitHub CLI's accounts for a refresh's work: the cards' refreshes for their age share gh's
/// answer. A state made with it has [`forget_gh_accounts`] run before it catches up with a change.
///
/// [`forget_gh_accounts`]: crate::github::forget_gh_accounts
pub(super) fn kept_gh_accounts() -> Vec<crate::gh_auth::GhAccount> {
    crate::github::kept_gh_accounts(cached::age_limit(GITHUB_MAX_AGE))
}

/// `GET /api/github`'s kept state for `profile`.
pub(super) fn github_cache(profile: &Profile) -> Cached<GithubFound> {
    let profile = profile.clone();
    Cached::new(GITHUB_MAX_AGE, move || github_found(&profile))
        .before_catching_up(crate::github::forget_gh_accounts)
}

/// What `GET /api/tracker` needs slow work for (#3180): the trackers' details and the runs
/// they wait for, the runs left open in other repositories, and whether the profile's GitHub
/// account has a token (`gh auth token`). An error is the server's, as the request answers it.
pub(super) type TrackerFound = Result<Value, String>;

/// Whether gh has a token for `profile`'s GitHub account.
async fn signed_in(profile: &Profile) -> bool {
    match profile.github() {
        Ok(account) => account.token().await.is_ok(),
        Err(_) => false,
    }
}

/// Works [`TrackerFound`] out for `profile`, on a refresh's blocking thread.
fn tracker_found(profile: &Profile) -> TrackerFound {
    cached::block_on(async {
        let profile = profile.reload()?;
        let signed_in = signed_in(&profile).await;
        let (main, tasks, other) = tokio::try_join!(
            tracker_details(&profile, Slot::Main),
            tracker_details(&profile, Slot::Tasks),
            tracker::waiting_other(&profile),
        )?;
        let mut state = json!({
            "linked": main.is_some(), "signed_in": signed_in, "tasks": tasks, "other": other,
        });
        if let Some(main) = main {
            state["tracker"] = main.info;
            state["waiting"] = json!(main.waiting);
            state["waiting_error"] = json!(main.waiting_error);
            state["error"] = json!(main.error);
        }
        anyhow::Ok(state)
    })
    .map_err(|e| format!("{e:#}"))
}

/// `GET /api/tracker`'s kept state for `profile`.
pub(super) fn tracker_cache(profile: &Profile) -> Cached<TrackerFound> {
    let profile = profile.clone();
    Cached::fallible("Tracker state", TRACKER_MAX_AGE, move || {
        tracker_found(&profile)
    })
}

/// Tells open pages which cards to load again when what their slow work found changes.
pub(super) fn wire(s: &AppState) {
    let event = |kind: &'static str| {
        let weak = Arc::downgrade(s);
        move || {
            if let Some(s) = weak.upgrade() {
                s.send(json!({ "type": kind }));
            }
        }
    };
    s.github_state.on_change(event("github"));
    s.tracker_state.on_change(event("tracker"));
    // Deliver the changed snapshot itself. In particular, a cold Settings visit shouldn't
    // need a second GET once its first background account check finishes.
    let weak = Arc::downgrade(s);
    s.repo_accounts.on_change(move || {
        if let Some(s) = weak.upgrade() {
            let accounts = match repo_settings::answer(s.repo_accounts.peek()) {
                Ok(Json(value)) | Err((_, Json(value))) => value,
            };
            s.send(json!({ "type": "repo-accounts", "accounts": accounts }));
        }
    });
}

/// Works `GET /api/github`'s state out again after an action changed it, such as deleting a
/// task branch, and waits for that refresh: the page's next look shows the change.
pub(super) async fn github_changed(s: &Shared) {
    s.github_state.refreshed().await;
}

/// Works `GET /api/tracker`'s state out again after an action changed it, such as linking a
/// tracker, and waits for that refresh: the page's next look shows the change.
async fn tracker_changed(s: &Shared) {
    s.tracker_state.refreshed().await;
}

/// GitHub: the profile's account, the GitHub CLI accounts it could use, and the
/// linked repositories with the branches agents' tasks made. It answers at once: the accounts
/// and branches are what the last refresh found (none before the first), which runs in the
/// background once they are stale, or when a repository was linked since (#3180). It reads the
/// profile's files, so it runs on a blocking thread.
pub(super) async fn github_state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || github_answer(&s))
        .await
        .map_err(internal)?
        .map(Json)
}

fn github_answer(s: &Shared) -> Result<Value, ApiError> {
    use crate::github::RepoStore;
    let profile = s.info.profile.reload().map_err(internal)?;
    let account = match &profile.config.github {
        Some(crate::profile::GithubAuth::Gh { user, host }) => {
            json!({ "user": user, "host": host })
        }
        None if profile.config.owner.is_some() => json!({ "owner": profile.config.owner }),
        None => Value::Null,
    };
    let linked = RepoStore::load(&profile.repos_path())
        .map_err(internal)?
        .repos;
    let (mut found, started) = s.github_state.fetch();
    if let Some(value) = &found.value {
        let mut asked = s.github_asked.lock().unwrap();
        let unseen: Vec<&PathBuf> = linked
            .iter()
            .map(|repo| &repo.path)
            .filter(|path| !value.branches.contains_key(*path))
            .collect();
        asked.retain(|path| unseen.contains(&path));
        let new = unseen.iter().any(|path| !asked.contains(*path));
        asked.extend(unseen.into_iter().cloned());
        drop(asked);
        // A repository linked since the state was worked out: a refresh this request started
        // began after it, but one that runs already may not have, so one follows it. Asked
        // once per repository, until a refresh sees it.
        if new && !started {
            found = s.github_state.changed();
        }
    }
    let mut repos = Vec::new();
    let shares = profile.shares().ok();
    for repo in linked {
        let branches = found
            .value
            .as_ref()
            .and_then(|found| found.branches.get(&repo.path))
            .cloned()
            .unwrap_or_else(|| json!([]));
        // Learn this repository: whether its owner saved a skill for it, or has a draft to
        // review.
        let skill = shares
            .as_ref()
            .and_then(|shares| shares.get(&repo.name))
            .is_some_and(|share| share.skill.is_some());
        let skill_draft = crate::repo_skill::has_draft(&profile.dir, &repo.name);
        repos.push(json!({
            "name": repo.name, "slug": repo.slug, "host": repo.host, "branch": repo.branch,
            "path": repo.path.display().to_string(), "branches": branches,
            "skill": skill, "skill_draft": skill_draft,
            "no_ci": !crate::add_ci::has_workflows(&repo.path),
        }));
    }
    let accounts = found
        .value
        .as_ref()
        .map_or_else(|| json!([]), |found| found.accounts.clone());
    let mut answer = json!({
        "account": account,
        "accounts": accounts,
        "repos": repos,
        "serving": s.info.serving,
        "copilot_review": profile.config.copilot_review,
        // A sign-in that waits for its code to be entered on GitHub, or the last one.
        "flow": s.gh.current(),
    });
    found.stamp(&mut answer);
    Ok(answer)
}

pub(super) async fn github_copilot_review(
    State(s): State<AppState>,
    Json(body): Json<ToggleBody>,
) -> Result<Json<Value>, ApiError> {
    s.info
        .profile
        .set_copilot_review(body.enabled)
        .map_err(|error| bad_request(format!("{error:#}")))?;
    Ok(Json(json!({ "copilot_review": body.enabled })))
}

#[derive(Deserialize)]
pub(super) struct GrantBody {
    /// Default: `project`, which the tracker's board needs.
    #[serde(default)]
    scopes: Vec<String>,
}

/// Gives the profile's GitHub account more scopes: gh is switched to it for the
/// refresh and back afterwards (see [`crate::gh_auth`]). Answers once gh shows its code.
pub(super) async fn github_grant(
    State(s): State<AppState>,
    Json(body): Json<GrantBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    if profile.config.owner.is_some() {
        return Err(bad_request(
            "a digital worker uses its owner's GitHub account: grant the scope on the owner's agent",
        ));
    }
    let Some(crate::profile::GithubAuth::Gh { user, host }) = profile.config.github.clone() else {
        return Err(bad_request("sign in to GitHub first"));
    };
    let scopes = if body.scopes.is_empty() {
        vec!["project".to_owned()]
    } else {
        body.scopes
    };
    crate::gh_auth::check_scopes(&scopes).map_err(|e| bad_request(format!("{e:#}")))?;
    let kind = crate::gh_auth::Kind::Grant {
        login: user,
        scopes,
    };
    let shared = s.clone();
    let flow =
        s.gh.start(kind, &host, move |flow| report_flow(&shared, &flow))
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "flow": flow })))
}

#[derive(Deserialize)]
pub(super) struct NewLoginBody {
    #[serde(default)]
    host: Option<String>,
    /// Scopes for the new account's token on top of gh's own (e.g. `project`, `workflow`).
    #[serde(default)]
    scopes: Vec<String>,
}

/// Signs another account in to the GitHub CLI and makes the profile use it; gh's active
/// account is switched back afterwards. Answers once gh shows its code.
pub(super) async fn github_sign_in_new(
    State(s): State<AppState>,
    Json(body): Json<NewLoginBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    if profile.config.owner.is_some() {
        return Err(bad_request(
            "digital workers use their owner's GitHub account",
        ));
    }
    let host = body
        .host
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| crate::profile::DEFAULT_GITHUB_HOST.to_owned());
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(bad_request(format!("{host:?} isn't a GitHub host name")));
    }
    crate::gh_auth::check_scopes(&body.scopes).map_err(|e| bad_request(format!("{e:#}")))?;
    let kind = crate::gh_auth::Kind::SignIn {
        scopes: body.scopes,
    };
    let shared = s.clone();
    let flow =
        s.gh.start(kind, &host, move |flow| {
            let crate::gh_auth::State::Done { login } = &flow.state else {
                report_flow(&shared, &flow);
                return;
            };
            // The profile uses the new account, once GitHub accepts its token.
            let (login, host) = (login.clone(), flow.host.clone());
            tokio::spawn(async move {
                let profile = shared.info.profile.clone();
                let used = tokio::task::spawn_blocking(move || {
                    profile.reload()?.github_login(&login, &host)
                })
                .await;
                match used {
                    Ok(Ok(_)) => {
                        report_flow(&shared, &flow);
                        // Which projects' documents can be read.
                        shared.broadcast_peers();
                    }
                    Ok(Err(e)) => shared.system(
                        "warn",
                        format!(
                            "Signed in to GitHub, but the profile can't use the account: {e:#}"
                        ),
                    ),
                    Err(e) => shared.system("warn", format!("{e:#}")),
                }
            });
        })
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "flow": flow })))
}

/// Says in the activity feed how a GitHub CLI sign-in ended.
fn report_flow(s: &Shared, flow: &crate::gh_auth::Flow) {
    use crate::gh_auth::State;
    let back = flow
        .active_before
        .as_deref()
        .map(|a| format!("; the GitHub CLI's active account is {a} again"))
        .unwrap_or_default();
    let who = flow.login.as_deref().unwrap_or("the account");
    let (level, text) = match &flow.state {
        State::Done { login } if flow.kind == "grant" => (
            "info",
            format!(
                "GitHub: {login}'s token now has the {} scope{}{back}",
                flow.scopes.join(", "),
                if flow.scopes.len() == 1 { "" } else { "s" }
            ),
        ),
        State::Done { login } => (
            "info",
            format!("Signed in to GitHub as {login}@{}{back}", flow.host),
        ),
        State::Failed { reason } if flow.kind == "grant" => (
            "warn",
            format!("Granting GitHub access to {who} failed: {reason}"),
        ),
        State::Failed { reason } => ("warn", format!("GitHub sign-in failed: {reason}")),
        State::Cancelled if flow.kind == "grant" => (
            "info",
            format!("Granting GitHub access to {who} cancelled{back}"),
        ),
        State::Cancelled => ("info", format!("GitHub sign-in cancelled{back}")),
        State::Waiting => return,
    };
    // A sign-in or a grant changes the accounts and their scopes, which the GitHub and Tracker
    // cards show.
    if matches!(flow.state, State::Done { .. }) {
        s.github_state.changed();
        s.tracker_state.changed();
        s.repo_accounts.changed();
    }
    s.system(level, text);
    if let Some(note) = &flow.note {
        s.system("warn", note.clone());
    }
    // A new account or scope: Get started's GitHub step may be done now.
    if matches!(flow.state, State::Done { .. }) {
        s.start_changed();
    }
}

pub(super) async fn github_flow(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "flow": s.gh.current() }))
}

pub(super) async fn cancel_github_flow(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "cancelled": s.gh.cancel() }))
}

#[derive(Deserialize)]
pub(super) struct GithubLoginBody {
    pub(super) user: String,
    pub(super) host: String,
}

#[derive(Serialize)]
struct TrackerDetails {
    #[serde(flatten)]
    info: Value,
    waiting: Vec<WaitingRun>,
    waiting_error: Option<String>,
    error: Option<String>,
}

async fn tracker_details(profile: &Profile, slot: Slot) -> Result<Option<TrackerDetails>> {
    if let Some((info, error)) = tracker::boards_status(profile, slot).await? {
        return Ok(Some(TrackerDetails {
            info: json!(info),
            waiting: Vec::new(),
            waiting_error: None,
            error,
        }));
    }
    let Some(config) = TrackerConfig::load(&slot.path(profile))? else {
        return Ok(None);
    };
    Ok(Some(match config.clone().connect(profile).await {
        Ok(tracker) => {
            let (waiting, waiting_error) = match tracker.waiting().await {
                Ok(waiting) => (waiting, None),
                Err(err) => (Vec::new(), Some(format!("{err:#}"))),
            };
            TrackerDetails {
                info: json!(tracker.info()),
                waiting,
                waiting_error,
                error: None,
            }
        }
        Err(err) => TrackerDetails {
            info: json!({ "repo": config.repo, "host": config.host, "project": config.project, "open_runs": config.open_runs }),
            waiting: Vec::new(),
            waiting_error: None,
            error: Some(format!("{err:#}")),
        },
    }))
}

/// The trackers: their details and the runs they wait for, the runs left open in other
/// repositories, and adding issues to the board. It answers at once from what the last refresh
/// found, which runs in the background once that is stale; before the first, nothing is linked
/// and `state_at_ms` is null (#3180).
pub(super) async fn tracker_state(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let found = s.tracker_state.get();
    let mut state = match &found.value {
        Some(Ok(state)) => state.clone(),
        Some(Err(e)) => return Err(internal(e)),
        None => json!({ "linked": false, "signed_in": false, "tasks": null, "other": [] }),
    };
    state["board_add"] = json!(s.board_adds.get());
    found.stamp(&mut state);
    Ok(Json(state))
}

#[derive(Deserialize)]
struct TrackerLink {
    /// `owner/repo`, or `ado:<organization>/<project>` for an Azure DevOps project's Azure
    /// Boards.
    repo: Option<String>,
    project: Option<String>,
    /// An Azure DevOps project's runs' work item type; by default its process's backlog type.
    work_item_type: Option<String>,
}

/// A tracker link checked before it is kept: a GitHub repository, or an Azure DevOps project.
enum Prepared {
    Github(Box<Tracker>),
    Boards(Box<tracker::LinkedBoards>),
}

impl Prepared {
    fn save(&mut self, profile: &Profile, slot: Slot) -> Result<()> {
        match self {
            Self::Github(tracker) => tracker.save_link(profile, slot, None),
            Self::Boards(linked) => linked.save(profile, slot, None),
        }
    }

    fn info(&self) -> Value {
        match self {
            Self::Github(tracker) => json!(tracker.info()),
            Self::Boards(linked) => json!(linked.info),
        }
    }

    /// Where it tracks runs, as the feed says it.
    fn place(&self) -> String {
        match self {
            Self::Github(tracker) => format!(
                "as issues of {}{}",
                tracker.config.repo,
                match (&tracker.board, &tracker.board_problem) {
                    (Some(board), _) => format!(" on the board {}", board.title),
                    (None, Some(_)) => " (the board isn't updated yet: see Settings)".to_owned(),
                    (None, None) => String::new(),
                }
            ),
            Self::Boards(linked) => format!(
                "in Azure Boards, as work items of Azure DevOps project {}{} with a Task per step",
                linked.info.project,
                linked
                    .info
                    .work_item_type
                    .as_deref()
                    .map(|kind| format!(" ({kind})"))
                    .unwrap_or_default()
            ),
        }
    }
}

impl TrackerLink {
    async fn prepare(self, profile: &Profile, slot: Slot) -> Result<Option<Prepared>, ApiError> {
        let given = |field: &Option<String>| field.as_deref().is_some_and(|v| !v.trim().is_empty());
        let Some(repo) = self.repo.filter(|repo| !repo.trim().is_empty()) else {
            if given(&self.project) {
                return Err(bad_request(format!(
                    "give a repository for the {}'s board",
                    slot.label()
                )));
            }
            return Ok(None);
        };
        if tracker::names_boards(&repo) {
            if given(&self.project) {
                return Err(bad_request(format!(
                    "{}: a board is a GitHub Project's, and an Azure DevOps project's Azure \
                     Boards need none",
                    slot.label()
                )));
            }
            return tracker::prepare_boards_link(profile, &repo, self.work_item_type.as_deref())
                .await
                .map(|linked| Some(Prepared::Boards(Box::new(linked))))
                .map_err(|err| bad_request(format!("{}: {err:#}", slot.label())));
        }
        if given(&self.work_item_type) {
            return Err(bad_request(format!(
                "{}: a work item type is for an Azure DevOps project \
                 (ado:<organization>/<project>)",
                slot.label()
            )));
        }
        tracker::prepare_link(profile, &repo, self.project.as_deref())
            .await
            .map(|tracker| Some(Prepared::Github(Box::new(tracker))))
            .map_err(|err| bad_request(format!("{}: {err:#}", slot.label())))
    }
}

#[derive(Deserialize)]
pub(super) struct TrackerBody {
    #[serde(flatten)]
    main: TrackerLink,
    tasks: Option<TrackerLink>,
}

#[derive(Deserialize)]
pub(super) struct TrackerQuery {
    #[serde(default, rename = "for")]
    slot: Slot,
}

#[derive(Deserialize)]
pub(super) struct TrackerRepoQuery {
    name: String,
    #[serde(default, rename = "for")]
    slot: Slot,
}

pub(super) async fn tracker_repo(
    State(s): State<AppState>,
    Query(query): Query<TrackerRepoQuery>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = tracker::open_repo(&profile, &query.name, query.slot)
        .await
        .map_err(|err| bad_request(format!("{err:#}")))?;
    Ok(Json(json!(tracker.info())))
}

#[derive(Deserialize)]
pub(super) struct TrackerIssueQuery {
    repo: Option<String>,
    #[serde(default, rename = "for")]
    slot: Slot,
}

/// Issue `number` in the selected or linked repository (null when it doesn't exist).
pub(super) async fn tracker_issue(
    State(s): State<AppState>,
    Path(number): Path<u64>,
    Query(query): Query<TrackerIssueQuery>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = match query.repo {
        Some(repo) => tracker::open_repo(&profile, &repo, query.slot).await,
        None => tracker::open(&profile, query.slot)
            .await
            .and_then(|linked| {
                linked.context("no tracker is linked: add tracker: owner/repo to the plan")
            }),
    }
    .map_err(|err| bad_request(format!("{err:#}")))?;
    let issue = tracker
        .issue_summary(number)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({ "repo": tracker.config.repo, "issue": issue })))
}

pub(super) async fn link_tracker(
    State(s): State<AppState>,
    Json(body): Json<TrackerBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let mut main = body.main.prepare(&profile, Slot::Main).await?;
    let mut tasks = match body.tasks {
        Some(tasks) => tasks.prepare(&profile, Slot::Tasks).await?,
        None => None,
    };
    if main.is_none() && tasks.is_none() {
        return Err(bad_request(
            "give a repository for the tracker or for tasks",
        ));
    }
    for (slot, prepared) in [(Slot::Main, &mut main), (Slot::Tasks, &mut tasks)] {
        if let Some(prepared) = prepared {
            prepared.save(&profile, slot).map_err(internal)?;
            s.suggestions.clear();
            let work = if slot == Slot::Tasks {
                "Task plans"
            } else {
                "Plan runs"
            };
            s.system("info", format!("{work} are tracked {}", prepared.place()));
        }
    }
    s.repo_accounts.changed();
    tracker_changed(&s).await;
    Ok(Json(json!({
        "linked": Slot::Main.path(&profile).is_file() || Slot::Main.boards_path(&profile).is_file(),
        "signed_in": signed_in(&profile).await,
        "tracker": main.map(|prepared| prepared.info()),
        "tasks": tasks.map(|prepared| prepared.info()),
    })))
}

pub(super) async fn unlink_tracker(
    State(s): State<AppState>,
    Query(query): Query<TrackerQuery>,
) -> Result<Json<Value>, ApiError> {
    let boards = tracker::boards_link(&s.info.profile, query.slot)
        .map_err(internal)?
        .is_some();
    if tracker::unlink(&s.info.profile, query.slot).map_err(internal)? {
        s.suggestions.clear();
        let which = if query.slot == Slot::Tasks {
            "tasks"
        } else {
            "main"
        };
        let left = if boards {
            "its work items stay in Azure Boards"
        } else {
            "its issues stay on GitHub"
        };
        s.system("info", format!("The {which} tracker was unlinked ({left})"));
        s.repo_accounts.changed();
        tracker_changed(&s).await;
    }
    Ok(Json(json!({ "linked": false })))
}

/// What GET /api/tracker/items reads (see [`tracker::ItemsRead`]); each left out reads as
/// `tracker items` does.
#[derive(Deserialize)]
pub(super) struct TrackerItemsQuery {
    /// `open`, or `all`: the open items first, then the rest.
    state: Option<tracker::ItemState>,
    /// Whether to read closed sub-issues (Show closed sub-issues).
    closed: Option<bool>,
    /// How many levels of sub-issues to read under each item, 1 to 3.
    depth: Option<usize>,
    /// Only the items changed since then (RFC 3339).
    since: Option<String>,
    /// Where an earlier read stopped: its `next`.
    after: Option<String>,
    /// How many pages of 100 items to read at most.
    pages: Option<usize>,
    /// Refresh the items kept in the background now (they are answered at once all the
    /// same).
    refresh: Option<bool>,
}

impl TrackerItemsQuery {
    /// Whether it asks for a read of its own (`since`, `after` or `pages`), instead of the
    /// items kept.
    fn direct(&self) -> bool {
        let given = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.is_empty());
        given(&self.since) || given(&self.after) || self.pages.is_some()
    }

    fn read(self) -> Result<tracker::ItemsRead, ApiError> {
        let mut read = tracker::ItemsRead {
            state: self.state,
            after: self.after.filter(|a| !a.is_empty()),
            ..Default::default()
        };
        if let Some(closed) = self.closed {
            read.closed = closed;
        }
        if let Some(depth) = self.depth {
            if !(1..=tracker::TREE_DEPTH).contains(&depth) {
                return Err(bad_request(format!(
                    "depth must be 1 to {}",
                    tracker::TREE_DEPTH
                )));
            }
            read.depth = depth;
        }
        if let Some(pages) = self.pages {
            if pages == 0 {
                return Err(bad_request("pages must be at least 1"));
            }
            read.pages = pages;
        }
        if let Some(since) = self.since.filter(|s| !s.is_empty()) {
            let at = chrono::DateTime::parse_from_rfc3339(&since).map_err(|_| {
                bad_request(format!(
                    "since must be a time such as 2026-01-31T09:00:00Z, not {since:?}"
                ))
            })?;
            read.since = Some(at.with_timezone(&chrono::Utc));
        }
        Ok(read)
    }
}

/// The tracker board's items (or the repository's open issues, without a board), with
/// their sub-issues and what they need, and notes on what couldn't be read. They come at
/// once from those kept of the repository and board ([`tracker::ItemCache`]), with when
/// they were read, whether more are coming (`more`) and whether a refresh is reading what
/// changed (`refreshing`). A query with `since`, `after` or `pages` reads GitHub itself,
/// and says where the items after them start (`next`).
pub(super) async fn tracker_items(
    State(s): State<AppState>,
    Query(query): Query<TrackerItemsQuery>,
) -> Result<Json<Value>, ApiError> {
    let direct = query.direct();
    let refresh = query.refresh.unwrap_or(false);
    let read = query.read()?;
    let profile = s.info.profile.reload().map_err(internal)?;
    if !direct {
        let config = tracker::TrackerConfig::load(&Slot::Main.path(&profile))
            .map_err(|e| bad_request(format!("{e:#}")))?
            .ok_or_else(|| bad_request("this agent has no tracker"))?;
        let key = tracker::CacheKey::new(&profile.name, &config, &read);
        let connect: tracker::Connect = Arc::new(move || {
            let profile = profile.clone();
            Box::pin(async move { tracker::open(&profile, Slot::Main).await })
        });
        let kept = tracker::item_cache()
            .items(key, connect, refresh)
            .await
            .map_err(|e| bad_request(format!("{e:#}")))?;
        return Ok(Json(json!({
            "items": kept.items,
            "notes": kept.notes,
            "next": null,
            "board": kept.board,
            "repo": config.repo,
            "read_at": kept.read_at,
            "more": kept.more,
            "refreshing": kept.refreshing,
            "refresh_error": kept.refresh_error,
        })));
    }
    let tracker = tracker::open(&profile, Slot::Main)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?
        .ok_or_else(|| bad_request("this agent has no tracker"))?;
    let found = tracker
        .read_items(&read)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!({
        "items": found.items,
        "notes": found.notes,
        "next": found.next,
        "board": tracker.board.as_ref().map(|b| json!({ "title": b.title, "url": b.url })),
        "repo": tracker.config.repo,
    })))
}

#[derive(Deserialize)]
pub(super) struct TrackerTreeQuery {
    /// The issue's GitHub id: its item's (or sub-issue's) `id`.
    id: String,
    /// Whether to read closed sub-issues (Show closed sub-issues).
    #[serde(default)]
    closed: bool,
}

/// An issue's sub-issues three levels down, for a tree read one level deep, when it opens.
pub(super) async fn tracker_item_tree(
    State(s): State<AppState>,
    Query(query): Query<TrackerTreeQuery>,
) -> Result<Json<Value>, ApiError> {
    if query.id.trim().is_empty() {
        return Err(bad_request("id names no issue"));
    }
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = tracker::open(&profile, Slot::Main)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?
        .ok_or_else(|| bad_request("this agent has no tracker"))?;
    let tree = tracker
        .sub_issue_tree(query.id.trim(), query.closed)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!(tree)))
}

/// The linked tracker, for Add existing issues: refused when there is none or it has no board.
async fn board_add_tracker(profile: &Profile, which: &tracker::AddItems) -> Result<Tracker> {
    which.check()?;
    let tracker = tracker::open(profile, Slot::Main)
        .await?
        .context("this agent has no tracker")?;
    tracker.can_add_to_board()?;
    Ok(tracker)
}

/// How many of the repository's issues and pull requests an add of the body would put on the
/// tracker's board (#2814): it adds nothing.
pub(super) async fn preview_board_add(
    State(s): State<AppState>,
    Json(body): Json<tracker::AddItems>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = board_add_tracker(&profile, &body)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let preview = tracker
        .preview_board_add(&body)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    Ok(Json(json!(preview)))
}

/// Starts putting the repository's chosen issues and pull requests on the tracker's board
/// (#2814). It runs on in the agent, in batches, until it ends or is stopped: GET says how far
/// it is, DELETE stops it, and the feed says what it did.
pub(super) async fn add_to_board(
    State(s): State<AppState>,
    Json(body): Json<tracker::AddItems>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = board_add_tracker(&profile, &body)
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    let add = s
        .board_adds
        .begin(&tracker.config.repo, &body, now_ms() as u64)
        .map_err(|e| {
            (
                StatusCode::CONFLICT,
                Json(json!({ "error": format!("{e:#}") })),
            )
        })?;
    let shared = s.clone();
    tokio::spawn(async move {
        let progress = shared.clone();
        // Its own task, so that one that panics still ends the add, as failed.
        let result = tokio::spawn(async move {
            tracker
                .add_to_board_with(&body, &|done, total| {
                    progress.board_adds.progress(done, total)
                })
                .await
        })
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("it stopped unexpectedly: {e}")));
        let Some(add) = shared.board_adds.end(result, now_ms() as u64) else {
            return;
        };
        match &add.error {
            Some(err) => shared.system(
                "warn",
                format!("Adding {} to the board failed: {err}", add.what),
            ),
            None => shared.system(
                "info",
                format!(
                    "Board of {}: {}",
                    add.repo,
                    add.summary.as_deref().unwrap_or_default()
                ),
            ),
        }
        for problem in &add.problems {
            shared.system("warn", format!("Tracker: {problem}"));
        }
    });
    Ok(Json(json!({ "add": add })))
}

/// The add of existing issues running now, else the last one since the agent started.
pub(super) async fn board_add_state(State(s): State<AppState>) -> Json<Value> {
    Json(json!({ "add": s.board_adds.get() }))
}

/// Stops the running add of existing issues before its next batch.
pub(super) async fn stop_board_add(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let add = s.board_adds.stop().map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    Ok(Json(json!({ "add": add })))
}

/// Closes the run issues whose sub-issues are all closed, and says what the rest wait for.
pub(super) async fn sync_tracker(State(s): State<AppState>) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let synced = tracker::sync_with(&profile, &|level, message| s.system(level, message))
        .await
        .map_err(|err| bad_request(format!("{err:#}")))?;
    if let Some(cleaned) = &synced.cleanup {
        if let Some(summary) = cleaned.summary() {
            s.system("info", summary);
        }
        for problem in &cleaned.problems {
            s.system(
                "warn",
                format!("Tracker cleanup (tried again on the next sync): {problem}"),
            );
        }
    }
    report_closed(&s, Slot::Main, &synced.main.closed);
    report_new_issues(&s, Slot::Main, &synced.main.added, &synced.main.problems);
    if let Some(tasks) = &synced.tasks {
        report_closed(&s, Slot::Tasks, &tasks.closed);
        report_new_issues(&s, Slot::Tasks, &tasks.added, &tasks.problems);
    }
    for repo in &synced.other {
        report_repository_runs(&s, repo);
    }
    tracker_changed(&s).await;
    Ok(Json(json!(synced)))
}

fn report_closed(shared: &AppState, slot: Slot, numbers: &[u64]) {
    for num in numbers {
        shared.system(
            "info",
            format!(
                "Run issue #{num} on the {} is closed: all its sub-issues are",
                slot.label()
            ),
        );
    }
    if numbers.is_empty() {
        return;
    }
    if let Ok(Some(tracker)) = tracker::TrackerConfig::load(&slot.path(&shared.profile_now())) {
        let why = ": all its sub-issues are";
        develop::follow::issues_closed(shared, &tracker.host, &tracker.repo, numbers, why);
    }
}

/// Says which new issues a look put on `slot`'s board, and what went wrong.
fn report_new_issues(shared: &AppState, slot: Slot, added: &[tracker::Added], problems: &[String]) {
    if !added.is_empty() {
        let numbers: Vec<String> = added.iter().map(|a| format!("#{}", a.number)).collect();
        shared.system(
            "info",
            format!(
                "Put {} new issue{} on the {}'s board as to do: {}",
                added.len(),
                if added.len() == 1 { "" } else { "s" },
                slot.label(),
                numbers.join(", ")
            ),
        );
    }
    for problem in problems {
        eprintln!(
            "putting new issues on the {}'s board: {problem}",
            slot.label()
        );
    }
}

fn report_repository_runs(shared: &AppState, repo: &tracker::RepositoryRuns) {
    for num in &repo.runs.closed {
        shared.system(
            "info",
            format!(
                "Run issue {}#{num} is closed: all its sub-issues are",
                repo.repo
            ),
        );
    }
    develop::follow::issues_closed(
        shared,
        &repo.host,
        &repo.repo,
        &repo.runs.closed,
        ": all its sub-issues are",
    );
    if let Some(err) = &repo.error {
        eprintln!("checking the open runs in {}: {err}", repo.repo);
    }
}

/// Suggest next (#2812): which of the board's Ready items to plan next and where, as the
/// profile's model ranks them from the plans running here and the files they change, the runs
/// that failed lately and the linked repositories' plan conventions (see
/// [`tracker::suggest_next`]). Its progress goes out as `plan-draft` events. It drafts, starts
/// and changes nothing, and what it answers is the model's, marked `untrusted`.
async fn suggest_next(s: &AppState, requested: Option<&str>) -> Result<suggest::Answer, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let provider = crate::plan_draft::provider_for(&profile, None).map_err(|e| {
        (
            StatusCode::CONFLICT,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    let model = crate::factory::draft::DraftModel::pick(&profile.models(), provider, None, None)
        .map_err(|e| bad_request(format!("{e:#}")))?;
    // As the board reads them, so a board shown already is read from what is kept.
    let read = tracker::ItemsRead {
        state: Some(tracker::ItemState::Open),
        closed: false,
        depth: 1,
        ..Default::default()
    };
    let mut notes = Vec::new();
    let (items, board, config) = match requested {
        Some(repo) => {
            let tracker = tracker::open_repo(&profile, repo, Slot::Main)
                .await
                .map_err(|e| bad_request(format!("{e:#}")))?;
            let found = tracker
                .read_items(&read)
                .await
                .map_err(|e| bad_request(format!("{e:#}")))?;
            notes.extend(found.notes);
            (found.items, tracker.board.is_some(), tracker.config)
        }
        _ => {
            let config = tracker::TrackerConfig::load(&Slot::Main.path(&profile))
                .map_err(|e| bad_request(format!("{e:#}")))?
                .ok_or_else(|| bad_request("this agent has no tracker"))?;
            let key = tracker::CacheKey::new(&profile.name, &config, &read);
            let reading = profile.clone();
            let connect: tracker::Connect = Arc::new(move || {
                let profile = reading.clone();
                Box::pin(async move { tracker::open(&profile, Slot::Main).await })
            });
            let kept = tracker::item_cache()
                .items(key, connect, false)
                .await
                .map_err(|e| bad_request(format!("{e:#}")))?;
            if let Some(error) = kept.refresh_error {
                return Err(bad_request(error));
            }
            if kept.more && kept.items.is_empty() {
                return Err(bad_request("The board's first page is still being read"));
            }
            if kept.more {
                notes.push("The board's items are still being read: some are left out".into());
            }
            notes.extend(kept.notes);
            (kept.items, kept.board.is_some(), config)
        }
    };
    let running = running_plans(s);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut ready = tracker::ready_items(&items, board, &config.repo, &running, now);
    let mut answer = suggest::Answer::new(&profile, &config, &read, notes);
    suggest::reconcile_pulls(s, &profile).await;
    let busy = answer.busy(s);
    ready.retain(|item| !busy.contains(item.repo.as_deref(), item.number));
    answer.ready = ready.len();
    if ready.is_empty() {
        return Ok(answer);
    }
    let _work = super::new_work(&s.agent, crate::agent::WorkKind::PlanDraft)?;
    let runs_dir = profile.runs_dir();
    let failed = tokio::task::spawn_blocking(move || tracker::failed_runs(&runs_dir, now))
        .await
        .map_err(internal)?;
    let squads = s.squads.lock().unwrap().clone();
    let conventions = match crate::github::RepoStore::load(&profile.repos_path()) {
        Ok(store) => crate::plan::conventions::Linked::load_fetched(&store)
            .await
            .prompt_text(&squads),
        Err(_) => String::new(),
    };
    let ctx = tracker::SuggestContext {
        ready,
        running,
        failed,
        squads,
        conventions,
    };
    let (executor, own) = factory::executor_for(s, provider).await?;
    let progress = |line: String| s.send(json!({ "type": "plan-draft", "progress": line }));
    let suggested = tracker::suggest_next(executor.as_ref(), model, &ctx, &progress).await;
    if let Some(own) = own {
        own.stop().await;
    }
    let suggested = suggested.map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("{e:#}") })),
        )
    })?;
    answer.provider = Some(provider);
    answer.suggested = suggested;
    Ok(answer)
}

#[derive(Deserialize)]
pub(super) struct CloseBody {
    number: u64,
    /// The issue's repository (`owner/name`); the linked tracker's when left out.
    #[serde(default)]
    repo: Option<String>,
}

/// Closes a board item whose sub-issues are all closed (#2812), as completed with its board
/// item Done; 409 while one of them is open, when it has none, or when it is closed already.
pub(super) async fn tracker_close(
    State(s): State<AppState>,
    Json(body): Json<CloseBody>,
) -> Result<Json<Value>, ApiError> {
    let profile = s.info.profile.reload().map_err(internal)?;
    let tracker = match body.repo.as_deref().map(str::trim) {
        Some(repo) if !repo.is_empty() => tracker::open_repo(&profile, repo, Slot::Main).await,
        _ => tracker::open(&profile, Slot::Main)
            .await
            .and_then(|linked| linked.context("this agent has no tracker")),
    }
    .map_err(|e| bad_request(format!("{e:#}")))?;
    let (repo, number) = (tracker.config.repo.clone(), body.number);
    let conflict = |message: String| (StatusCode::CONFLICT, Json(json!({ "error": message })));
    let closing = tracker
        .close_done(
            number,
            "Closed from the board in Proofkin: all of its sub-issues are closed.",
        )
        .await
        .map_err(|e| bad_request(format!("{e:#}")))?;
    match closing {
        tracker::Closing::Closed { url } => {
            s.system(
                "info",
                format!("Issue {repo}#{number} is closed from the board: all its sub-issues are"),
            );
            let (host, why) = (&tracker.config.host, ": all its sub-issues are");
            develop::follow::issues_closed(&s, host, &repo, &[number], why);
            Ok(Json(json!({
                "closed": true,
                "repo": repo,
                "number": number,
                "url": url,
            })))
        }
        tracker::Closing::SubIssuesOpen { open, total } => Err(conflict(format!(
            "issue {repo}#{number} still has {open} of its {total} sub-issues open: close them \
             first"
        ))),
        tracker::Closing::NoSubIssues => Err(conflict(format!(
            "issue {repo}#{number} has no sub-issues: close it on GitHub"
        ))),
        tracker::Closing::ClosedAlready => {
            Err(conflict(format!("issue {repo}#{number} is closed already")))
        }
    }
}

/// Every 10 minutes (`PROOFKIN_TRACKER_SETTLE_SECS`; 0: never), closes the tracked run
/// issues whose pull requests have all merged (see [`crate::tracker::settle`]), and puts the
/// issues filed since on the trackers' boards (see [`crate::tracker::add_new_issues`]).
pub(super) fn settle_tracked_runs(shared: &AppState) {
    let secs = crate::profile::env_setting("TRACKER_SETTLE_SECS")
        .and_then(|v| v.parse().ok())
        .unwrap_or(600);
    if secs == 0 {
        return;
    }
    let weak = Arc::downgrade(shared);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(secs));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let Some(s) = weak.upgrade() else { break };
            let profile = s.profile_now();
            let notify = |level: &str, message| s.system(level, message);
            let (linked, other, new) = tokio::join!(
                tracker::settle_with(&profile, &notify),
                tracker::settle_other_with(&profile, &notify),
                tracker::add_new_issues(&profile),
            );
            let mut closed_any = false;
            for (slot, closed) in linked {
                match closed {
                    Ok(closed) => {
                        closed_any |= !closed.is_empty();
                        report_closed(&s, slot, &closed);
                    }
                    Err(err) => eprintln!("settling the {}: {err:#}", slot.label()),
                }
            }
            for (slot, new) in new {
                match new {
                    Ok(new) => report_new_issues(&s, slot, &new.added, &new.problems),
                    Err(err) => eprintln!(
                        "putting new issues on the {}'s board: {err:#}",
                        slot.label()
                    ),
                }
            }
            match other {
                Ok(repos) => {
                    for repo in &repos {
                        closed_any |= !repo.runs.closed.is_empty();
                        report_repository_runs(&s, repo);
                    }
                }
                Err(err) => eprintln!("settling run issues in other repositories: {err:#}"),
            }
            match tracker::close_ended_runs(&profile, &notify).await {
                Ok(closed) => closed_any |= closed > 0,
                Err(err) => eprintln!("closing what ended runs left: {err:#}"),
            }
            // The Tracker card lists the runs left open.
            if closed_any {
                s.tracker_state.changed();
            }
        }
    });
}
