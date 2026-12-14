//! Projects of several repositories (#1158). An app is often several repositories: a web
//! frontend, an API, workers, infrastructure. A project links them, names the repository its
//! plans are tracked in, and the order their changes land in (the API before the web app
//! that calls it). A plan is in one with `project: NAME` (see [`crate::plan::FORMAT`]):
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

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::agent::PeerInfo;
use crate::plan::{Plan, Problem, SquadStore, Step, StepState, Target};
use crate::profile::Profile;

/// The most repositories a project links.
pub const MAX_REPOS: usize = 20;

/// Several repositories planned together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    /// Its repositories (`owner/repo`) in the order their changes land: a pull request in
    /// one merges after the plan's pull requests in those before it.
    pub repos: Vec<String>,
    /// The repository its plans' runs are tracked in.
    pub tracker: String,
}

impl Project {
    /// Project `name` of `repos`, whose changes land in `order` (the repositories that land
    /// first, in order; the others follow as `repos` gives them), tracked in `tracker` (by
    /// default the first repository given).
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
        let mut given: Vec<String> = Vec::new();
        for repo in repos.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            if !crate::github::valid_repo_slug(repo) {
                bail!("{repo:?} isn't a repository: write owner/repo");
            }
            if given.iter().any(|r| r.eq_ignore_ascii_case(repo)) {
                bail!("{repo} is given twice");
            }
            given.push(repo.to_owned());
        }
        if given.len() < 2 {
            bail!("a project links several repositories: give at least two");
        }
        if given.len() > MAX_REPOS {
            bail!("a project links at most {MAX_REPOS} repositories");
        }
        let mut landing: Vec<String> = Vec::new();
        for repo in order.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
            let Some(known) = given.iter().find(|r| r.eq_ignore_ascii_case(repo)) else {
                bail!("the order names {repo}, which isn't one of the project's repositories");
            };
            if landing.contains(known) {
                bail!("the order names {repo} twice");
            }
            landing.push(known.clone());
        }
        let rest: Vec<String> = given
            .iter()
            .filter(|r| !landing.contains(r))
            .cloned()
            .collect();
        landing.extend(rest);
        let tracker = tracker
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(&given[0]);
        if !crate::github::valid_repo_slug(tracker) {
            bail!("the tracker {tracker:?} isn't a repository: write owner/repo");
        }
        Ok(Self {
            name: name.to_owned(),
            repos: landing,
            tracker: tracker.to_owned(),
        })
    }

    /// Where `repo` comes in the order the project's changes land (0: first); none when it
    /// isn't one of its repositories.
    pub fn rank(&self, repo: &str) -> Option<usize> {
        self.repos.iter().position(|r| r.eq_ignore_ascii_case(repo))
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

/// The repository (`owner/repo`) step `step` works in: the one linked to its folder, as its
/// peer shares it, or as every connected member of its squad that shares it does. None when
/// that isn't known.
pub fn step_repo(step: &Step, peers: &[PeerInfo], squads: &SquadStore) -> Option<String> {
    let folder = step.share.as_deref()?;
    let linked = |peer: &PeerInfo| {
        peer.shares
            .iter()
            .find(|share| share.name == folder)
            .and_then(|share| share.repo_parts())
            .map(|(_, slug)| slug.to_owned())
    };
    match &step.target {
        Target::Peer(name) => peers.iter().find(|p| &p.name == name).and_then(linked),
        Target::Squad(name) => {
            let mut repos = squads.online(name, peers)?.into_iter().filter_map(linked);
            let first = repos.next()?;
            repos
                .all(|repo| repo.eq_ignore_ascii_case(&first))
                .then_some(first)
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
) -> BTreeMap<String, String> {
    plan.steps
        .iter()
        .filter_map(|step| Some((step.id.clone(), step_repo(step, peers, squads)?)))
        .collect()
}

/// The folders connected `peers` share that are linked to `repo`, as steps name them
/// (`@peer:folder`).
pub fn folders_of(repo: &str, peers: &[PeerInfo]) -> Vec<String> {
    peers
        .iter()
        .filter(|peer| crate::profile::name_ok(&peer.name))
        .flat_map(|peer| {
            peer.shares
                .iter()
                .filter(|share| crate::profile::name_ok(&share.name))
                .filter(|share| {
                    share
                        .repo_parts()
                        .is_some_and(|(_, slug)| slug.eq_ignore_ascii_case(repo))
                })
                .map(move |share| format!("@{}:{}", peer.name, share.name))
        })
        .collect()
}

/// What a model that plans work in `project` is told of it: its repositories in the order
/// their changes land, with the folders of connected `peers` linked to each, and its tracker.
pub fn prompt_text(project: &Project, peers: &[PeerInfo]) -> String {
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
    text += &format!("Its runs are tracked in {}.", project.tracker);
    text
}

/// The plan's pull request steps by repository, in `project`'s landing order (each
/// repository's in plan order); repositories without one are left out. `repos` are the
/// steps' repositories ([`plan_repos`]).
pub fn pull_order(
    project: &Project,
    plan: &Plan,
    repos: &BTreeMap<String, String>,
) -> Vec<(String, Vec<String>)> {
    project
        .repos
        .iter()
        .filter_map(|repo| {
            let steps: Vec<String> = plan
                .steps
                .iter()
                .filter(|step| {
                    step.pr
                        && repos
                            .get(&step.id)
                            .is_some_and(|r| r.eq_ignore_ascii_case(repo))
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
    repos: &BTreeMap<String, String>,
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
/// when the plan orders them itself (`after`, or an [`inversion`]). `repos` are the steps'
/// repositories ([`plan_repos`]) and `states` their states.
pub fn hold(
    project: &Project,
    plan: &Plan,
    step: &str,
    repos: &BTreeMap<String, String>,
    states: &BTreeMap<String, StepState>,
) -> Option<Hold> {
    let lands = repos.get(step)?;
    let own = project.rank(lands)?;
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
            let rank = project.rank(repo).filter(|rank| *rank < own)?;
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
                repo: repo.clone(),
                lands: lands.clone(),
                project: project.name.clone(),
                stopped,
            };
            Some(((!stopped, rank, index), hold))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, hold)| hold)
}

/// What the plan check says of `plan` in `project`, with `peers` connected and `squads`:
/// warnings for a step whose folder is linked to a repository outside the project, a pull
/// request step whose repository isn't known (it doesn't merge in the project's order), and
/// a plan that orders its pull requests against the project's order.
pub fn warnings(
    project: &Project,
    plan: &Plan,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<Problem> {
    let repos = plan_repos(plan, peers, squads);
    let warning = |step: &str, message: String| Problem {
        step: Some(step.to_owned()),
        claim: None,
        code: None,
        error: false,
        info: false,
        details: Vec::new(),
        message,
        fixes: Vec::new(),
    };
    let name = &project.name;
    let mut problems = Vec::new();
    for step in &plan.steps {
        match repos.get(&step.id) {
            Some(repo) if project.rank(repo).is_none() => problems.push(warning(
                &step.id,
                format!(
                    "its folder is linked to {repo}, which isn't one of project {name}'s \
                     repositories ({})",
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
        problems.push(warning(
            &step,
            format!(
                "it waits for step {later}'s pull request in {}, which lands after {} in \
                 project {name}: the plan's order wins, so its pull requests don't merge in \
                 the project's order",
                repos[&later], repos[&step]
            ),
        ));
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{Access, Provider};
    use crate::plan::merge_queue::{self, Entry};
    use crate::shares::ShareInfo;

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

    /// A connected peer sharing `folders` (name, linked repository) for pull requests.
    fn peer(name: &str, folders: &[(&str, &str)]) -> PeerInfo {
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
        }
    }

    #[test]
    fn a_project_of_three_repositories_keeps_its_landing_order_and_tracker() {
        let shop = shop();
        assert_eq!(shop.repos, ["acme/infra", "acme/api", "acme/web"]);
        // Without a tracker, the first repository given tracks its runs.
        assert_eq!(shop.tracker, "acme/web");
        assert_eq!(shop.rank("ACME/API"), Some(1));
        assert_eq!(shop.rank("acme/other"), None);
        let tracked = Project::new(
            " shop ",
            &strings(&["acme/web", "acme/api", " acme/infra "]),
            &[],
            Some("acme/planning"),
        )
        .unwrap();
        assert_eq!(tracked.name, "shop");
        assert_eq!(tracked.repos, ["acme/web", "acme/api", "acme/infra"]);
        assert_eq!(tracked.tracker, "acme/planning");

        let refused = |name: &str, repos: &[&str], order: &[&str], tracker: Option<&str>| {
            let error = Project::new(name, &strings(repos), &strings(order), tracker).unwrap_err();
            format!("{error:#}")
        };
        let three = ["acme/web", "acme/api", "acme/infra"];
        assert_eq!(
            refused("shop", &["acme/web"], &[], None),
            "a project links several repositories: give at least two"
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
            prompt_text(&shop, &peers),
            "Project shop links these repositories, in the order their changes land:\n\
             1. acme/infra: @ops:infra\n\
             2. acme/api: @dev:api\n\
             3. acme/web: @dev:web\n\
             Its runs are tracked in acme/web."
        );
        let alone = [peer("ops", &[("infra", "acme/infra")])];
        assert!(prompt_text(&shop, &alone).contains("3. acme/web: no folder you may use"));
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
        assert_eq!(repos["infra-pr"], "acme/infra");
        assert_eq!(repos["api-b"], "acme/api");
        assert_eq!(repos["web-pr"], "acme/web");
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
                let (repo, n) = (&repos[step], number(step));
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
}
