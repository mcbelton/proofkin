//! The boss's clones of its linked repositories, kept current where it reads them (#1576).
//!
//! The plan drafter and the plan check read a linked repository's plan conventions from its
//! clone ([`crate::plan::conventions::Linked::load`]), and the plan check and
//! [`crate::plan::Plan::prepare`] its skills ([`crate::skills::Skills::sections_in`]). A clone
//! moves only when a task starts in it, so a boss whose steps all run on peers would read a
//! copy days old. So the boss brings the clones those read up to date before it drafts a
//! plan ([`Clones::update_all`]), checks one or starts a run ([`Clones::update_plan`]), and
//! every [`EVERY`] while it runs ([`keep_current`]), as it does the copies it reads the
//! conventions of its projects' other repositories from ([`Linked::repos_of`]): with
//! [`super::GithubCredentials::update_clone`] and the account of the repository's host,
//! fetching at most [`MAX_AGE`] after the last fetch, as a task does before it starts. That
//! never moves a clone with local changes the update would overwrite, another branch checked
//! out, or commits the repository hasn't; nor is a clone a task works in moved. Such a clone
//! is read as it is ([`Kept`]): each check and draft that reads it warns of it, and the feed
//! says so once ([`Notices`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{CloneUpdate, GithubCredentials, Repo, RepoStore, local_git};
use crate::agent::{Agent, PeerInfo};
use crate::azure_repos::AzureRepos;
use crate::plan::conventions::Linked;
use crate::plan::{Plan, Problem, SquadStore};
use crate::profile::Profile;
use crate::project::{Project, ProjectStore};
use crate::repo_account::{Cli, RepoHost};

/// How long after a clone's last fetch the boss fetches again before it reads the clone: as
/// a task does before it starts.
pub const MAX_AGE: Duration = super::FETCH_AGE;

/// How often the boss brings its linked clones, and its projects' copies, up to date while it
/// runs.
pub const EVERY: Duration = Duration::from_secs(10 * 60);

/// The plan check's code for its warning about a clone read as it is.
pub const CODE: &str = "old_clone";

/// Why a clone a task works in isn't brought up to date.
const IN_USE: &str = "a task works in it now";

/// A linked repository's clone the boss reads as it is: it wasn't brought up to date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// The folder the repository is linked as.
    pub folder: String,
    /// `owner/repo`.
    pub slug: String,
    pub path: PathBuf,
    /// Its commit, abbreviated, when git could say.
    pub head: Option<String>,
    /// When that commit was made, in Unix seconds, when git could say.
    pub committed: Option<u64>,
    /// Why it wasn't brought up to date.
    pub why: String,
}

impl Kept {
    /// What the plan check, the drafter's result and the feed say of it at `now` (Unix
    /// seconds): which clone, its commit and how old that is, and why.
    pub fn text(&self, now: u64) -> String {
        let at = match (&self.head, self.committed) {
            (Some(head), Some(made)) => {
                format!("at commit {head}, made {}", ago(now.saturating_sub(made)))
            }
            (Some(head), None) => format!("at commit {head}"),
            (None, _) => "as it is".to_owned(),
        };
        format!(
            "Reading an old copy of folder '{}' ({}): its clone in {} stays {at}, not brought \
             up to date with its repository: {}",
            self.folder,
            self.slug,
            self.path.display(),
            self.why
        )
    }
}

/// How long ago `secs` seconds was, in words: "less than a minute ago", "12 minutes ago",
/// "41 hours ago", "3 days ago".
pub(crate) fn ago(secs: u64) -> String {
    let (n, unit) = match secs / 60 {
        0 => return "less than a minute ago".to_owned(),
        minutes @ 1..120 => (minutes, "minute"),
        minutes @ 120..2880 => (minutes / 60, "hour"),
        minutes => (minutes / 1440, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// What bringing clones up to date did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Updated {
    /// The clones that have their repository's latest commit now.
    pub current: Vec<PathBuf>,
    /// Those read as they are.
    pub kept: Vec<Kept>,
}

impl Updated {
    /// The plan check's warning for each clone read as it is: one each, whatever number of
    /// steps or folders read it.
    pub fn problems(&self) -> Vec<Problem> {
        let now = crate::runs::unix_now();
        self.kept
            .iter()
            .map(|kept| Problem {
                step: None,
                claim: None,
                code: Some(CODE),
                error: false,
                info: false,
                details: Vec::new(),
                message: kept.text(now),
                fixes: Vec::new(),
            })
            .collect()
    }
}

/// What the feed was told of the clones read as they are: each once, until it is read as it
/// is at another commit or for another reason, or was brought up to date since. git's words
/// in a reason don't make it another (see [`reason`]).
#[derive(Debug, Default)]
pub struct Notices(Mutex<HashMap<PathBuf, (Option<String>, String)>>);

impl Notices {
    /// The clones `updated` reads as they are that the feed wasn't told of yet, as they are
    /// now; those it brought up to date are forgotten.
    pub fn news<'a>(&self, updated: &'a Updated) -> Vec<&'a Kept> {
        let mut told = self.0.lock().unwrap();
        for path in &updated.current {
            told.remove(path);
        }
        updated
            .kept
            .iter()
            .filter(|kept| {
                let said = (kept.head.clone(), reason(&kept.why).to_owned());
                told.insert(kept.path.clone(), said.clone()) != Some(said)
            })
            .collect()
    }
}

/// Why a clone was read as it is, without git's words in parentheses, which can differ each
/// time for the same reason: "couldn't fetch the repository's main" of "couldn't fetch the
/// repository's main (git fetch failed: … Failed to connect to github.com port 443 after
/// 21045 ms …)".
fn reason(why: &str) -> &str {
    why.split_once(" (").map_or(why, |(reason, _)| reason)
}

/// Whether a task works in a folder now, by its path.
type Busy = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// The clones of a profile's linked repositories, brought up to date with its GitHub account
/// before the boss reads them.
#[derive(Clone)]
pub struct Clones {
    profile: Profile,
    /// A clone it says a task works in isn't moved under the task.
    busy: Option<Busy>,
}

impl Clones {
    /// `profile`'s linked repositories' clones, with the accounts of their hosts as they are
    /// now.
    pub fn of(profile: &Profile) -> Self {
        Self {
            profile: profile.clone(),
            busy: None,
        }
    }

    /// Never moves a clone `busy` says a task works in now.
    pub fn sparing(mut self, busy: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Self {
        self.busy = Some(Arc::new(busy));
        self
    }

    /// Brings every linked repository's clone up to date before a plan is drafted: the
    /// drafter reads all their plan conventions, and the skills of those its plan uses. For a
    /// draft in `project`, so are the copies Connect a repository reads of its repositories
    /// that only peers hold (#4421). A clone a task works in is read as it is.
    pub async fn update_all(&self, project: Option<&Project>) -> Updated {
        let repos = self.repos_with_copies(project);
        self.update(repos.iter().collect(), true).await
    }

    /// Brings the clones of the linked repositories `plan`'s steps' folders use up to date
    /// (see [`of_plan`]), before the plan check reads their plan conventions and skills or a
    /// run's start looks its skills up in them. For a plan in a project, so are the clones and
    /// copies of all its repositories, as the check reads them whatever its folders are named
    /// (#4421). A clone a task works in is read as it is.
    pub async fn update_plan(
        &self,
        plan: &Plan,
        peers: &[PeerInfo],
        squads: &SquadStore,
    ) -> Updated {
        let project = crate::project::named_by(&self.profile, plan);
        let repos = self.repos_with_copies(project.as_ref());
        let used = of_plan(&repos, plan, project.as_ref(), peers, squads);
        self.update(used, true).await
    }

    /// Brings every linked repository's clone up to date, and the copies the conventions of any
    /// project's other repositories are read from, as a scheduled or resumed run in a project
    /// reads them with no update of its own (#4421): but those a task works in now, which are
    /// left for the next time.
    pub async fn update_idle(&self) -> Updated {
        let projects = ProjectStore::load(&self.profile.projects_path()).unwrap_or_default();
        let repos = self.repos_with_copies(&projects.projects);
        self.update(repos.iter().collect(), false).await
    }

    /// The profile's linked repositories; none when their list can't be read (the plan
    /// conventions say why).
    fn repos(&self) -> Vec<Repo> {
        RepoStore::load(&self.profile.repos_path())
            .map(|store| store.repos)
            .unwrap_or_default()
    }

    /// [`Self::repos`], then the copies the conventions of `projects`' other repositories are
    /// read from (see [`Linked::repos_of`]), each once.
    fn repos_with_copies<'a>(&self, projects: impl IntoIterator<Item = &'a Project>) -> Vec<Repo> {
        let mut repos = self.repos();
        for project in projects {
            for repo in Linked::repos_of(&self.profile, Some(project)).0.repos {
                if !repos.iter().any(|r| r.path == repo.path) {
                    repos.push(repo);
                }
            }
        }
        repos
    }

    fn in_use(&self, repo: &Repo) -> bool {
        self.busy.as_ref().is_some_and(|busy| busy(&repo.path))
    }

    /// Brings `repos`' clones up to date one at a time, each with the account of its host
    /// as a task's is ([`crate::pulls::ProfilePulls`]): one on Azure Repos with the account
    /// its owner connected it to; one on GitHub with the account its owner connected it to
    /// (see [`crate::repo_account::github_for`]), any other with the profile's GitHub account,
    /// which is asked for its token only when such a clone is to be updated. One a task works
    /// in is read as it is when `say_in_use`, else left out. In a task of its own, so a caller
    /// that stops waiting (a page closed while its plan is checked) doesn't stop git halfway
    /// through moving a clone, which could leave the clone's locks behind.
    async fn update(&self, repos: Vec<&Repo>, say_in_use: bool) -> Updated {
        let this = self.clone();
        let repos: Vec<Repo> = repos.into_iter().cloned().collect();
        tokio::spawn(async move { this.update_each(&repos, say_in_use).await })
            .await
            .unwrap_or_default()
    }

    async fn update_each(&self, repos: &[Repo], say_in_use: bool) -> Updated {
        let mut updated = Updated::default();
        let mut account: Option<Result<GithubCredentials, String>> = None;
        for repo in repos {
            if self.in_use(repo) {
                if say_in_use {
                    updated.kept.push(kept(repo, None, IN_USE.to_owned()).await);
                }
                continue;
            }
            let result = if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos {
                let result = match AzureRepos::for_linked(&self.profile, repo.clone()).await {
                    Ok(azure) => azure.update(MAX_AGE).await,
                    Err(e) => Err(e),
                };
                result.map_err(|e| format!("{e:#}"))
            } else {
                let creds =
                    match crate::repo_account::kept_github(&self.profile, &repo.host, &repo.slug) {
                        Ok(Some(_)) => crate::repo_account::github_for(
                            &self.profile,
                            &repo.host,
                            &repo.slug,
                            &Cli::gh(),
                        )
                        .await
                        .map_err(|e| format!("{e:#}")),
                        Ok(None) => account
                            .get_or_insert_with(|| {
                                self.profile.github().map_err(|e| format!("{e:#}"))
                            })
                            .clone(),
                        Err(e) => Err(format!("{e:#}")),
                    };
                match creds {
                    Ok(creds) => creds
                        .update_clone(repo, MAX_AGE)
                        .await
                        .map_err(|e| format!("{e:#}")),
                    Err(why) => Err(why),
                }
            };
            match result {
                Ok(CloneUpdate::Current { .. } | CloneUpdate::Moved { .. }) => {
                    updated.current.push(repo.path.clone());
                }
                Ok(CloneUpdate::Kept { head, why }) => {
                    updated.kept.push(kept(repo, Some(head), why).await);
                }
                Ok(CloneUpdate::NotLinked) => {}
                Err(why) => updated.kept.push(kept(repo, None, why).await),
            }
        }
        updated
    }
}

/// Brings `agent`'s linked clones, and its projects' copies, up to date every [`EVERY`] while it
/// runs, with the profile `profile` gives each time (none stops it), but never one its tasks
/// work in, which waits for the next time ([`Clones::update_idle`]): so what the boss reads of
/// them doesn't fall behind while all the steps run on peers. `tell` hears what each update did.
pub fn keep_current(
    agent: &Agent,
    profile: impl Fn() -> Option<Profile> + Send + 'static,
    tell: impl Fn(&Updated) + Send + 'static,
) {
    let agent = agent.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = agent.wait_stopped() => return,
                () = tokio::time::sleep(EVERY) => {}
            }
            let Some(profile) = profile() else { return };
            let busy = agent.clone();
            let updated = Clones::of(&profile)
                .sparing(move |path| busy.works_in(path))
                .update_idle()
                .await;
            tell(&updated);
        }
    });
}

/// `repo`'s clone, read as it is at commit `head` (git's, when not given), because `why`.
async fn kept(repo: &Repo, head: Option<String>, why: String) -> Kept {
    let logged = match local_git(&repo.path, &["log", "-1", "--format=%h %ct"]).await {
        Ok((true, out)) => out,
        _ => String::new(),
    };
    let mut logged = logged.split_whitespace();
    let (commit, made) = (logged.next(), logged.next());
    Kept {
        folder: repo.name.clone(),
        slug: repo.slug.clone(),
        path: repo.path.clone(),
        head: head.or_else(|| commit.map(str::to_owned)),
        committed: made.and_then(|made| made.parse().ok()),
        why,
    }
}

/// The repositories of `repos` whose clones `plan` reads, each once: those its steps'
/// folders are linked as, whose skills the steps may name, and those the peers its steps run
/// on share the folders of (see [`crate::project::step_repo`]), whose plan conventions they
/// follow; then those of its `project`, which a folder of another name may be of while no peer
/// says so.
fn of_plan<'a>(
    repos: &'a [Repo],
    plan: &Plan,
    project: Option<&Project>,
    peers: &[PeerInfo],
    squads: &SquadStore,
) -> Vec<&'a Repo> {
    let mut used: Vec<&Repo> = Vec::new();
    for step in &plan.steps {
        let Some(folder) = step.share.as_deref() else {
            continue;
        };
        let shared = crate::project::step_repo(step, peers, squads);
        for repo in repos {
            let reads = repo.name == folder
                || shared
                    .as_ref()
                    .is_some_and(|shared| shared.slug.eq_ignore_ascii_case(&repo.slug));
            if reads && !used.iter().any(|u| u.path == repo.path) {
                used.push(repo);
            }
        }
    }
    if let Some(project) = project {
        for repo in repos {
            if project.links(&repo.host, &repo.slug) && !used.iter().any(|u| u.path == repo.path) {
                used.push(repo);
            }
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept_for(why: &str) -> Kept {
        Kept {
            folder: "app".into(),
            slug: "acme/app".into(),
            path: PathBuf::from("repos").join("app"),
            head: Some("d59cd08".into()),
            committed: Some(1_000),
            why: why.into(),
        }
    }

    /// The feed hears of a clone read as it is once, however many checks, drafts, starts and
    /// timer ticks read it so; again once it is kept for another reason, or kept again after
    /// it was brought up to date.
    #[test]
    fn the_feed_hears_of_a_kept_clone_once_until_it_changes_or_was_brought_up_to_date() {
        let notices = Notices::default();
        let local = Updated {
            kept: vec![kept_for("the update would overwrite its local changes")],
            ..Updated::default()
        };
        assert_eq!(notices.news(&local), [&local.kept[0]]);
        assert!(notices.news(&local).is_empty(), "said once");
        let ahead = Updated {
            kept: vec![kept_for("its main has 1 commit the repository's hasn't")],
            ..Updated::default()
        };
        assert_eq!(notices.news(&ahead), [&ahead.kept[0]], "another reason");
        assert!(notices.news(&ahead).is_empty());
        let current = Updated {
            current: vec![PathBuf::from("repos").join("app")],
            ..Updated::default()
        };
        assert!(notices.news(&current).is_empty());
        assert_eq!(
            notices.news(&ahead),
            [&ahead.kept[0]],
            "kept again after it was brought up to date"
        );
        let text = ahead.kept[0].text(1_000 + 41 * 3600);
        assert!(
            text.starts_with("Reading an old copy of folder 'app' (acme/app): its clone in ")
                && text.ends_with(
                    " stays at commit d59cd08, made 41 hours ago, not brought up to date with \
                     its repository: its main has 1 commit the repository's hasn't"
                ),
            "{text}"
        );
    }

    /// A clone whose repository can't be reached is kept for the same reason at each plan
    /// check and every 10 minutes, though git says how long each fetch waited: the feed
    /// hears of it once, not at each check.
    #[test]
    fn the_feed_hears_once_of_a_clone_it_cant_fetch_however_git_words_each_failure() {
        let notices = Notices::default();
        let offline = |ms: u32| Updated {
            kept: vec![kept_for(&format!(
                "couldn't fetch the repository's main (git fetch failed: fatal: unable to \
                 access 'https://github.com/acme/app.git/': Failed to connect to github.com \
                 port 443 after {ms} ms: Could not connect to server)"
            ))],
            ..Updated::default()
        };
        let first = offline(21045);
        assert_eq!(notices.news(&first), [&first.kept[0]]);
        assert!(notices.news(&offline(21032)).is_empty(), "the same reason");
        let local = Updated {
            kept: vec![kept_for("the update would overwrite its local changes")],
            ..Updated::default()
        };
        assert_eq!(notices.news(&local), [&local.kept[0]], "another reason");
    }

    /// A clone of a repository linked on Azure Repos is brought up to date with the account
    /// its owner connected the repository to, as a task's is, not with the profile's GitHub
    /// account: with none connected, it is read as it is, and the warning says so.
    #[tokio::test]
    async fn a_clone_on_azure_repos_is_brought_up_to_date_with_its_own_account_not_githubs() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let clone = home.path().join("app");
        RepoStore {
            repos: vec![Repo {
                name: "app".into(),
                slug: "acme/app/app".into(),
                host: "dev.azure.com".into(),
                path: clone.clone(),
                branch: "main".into(),
            }],
        }
        .save(&profile.repos_path())
        .unwrap();

        let updated = Clones::of(&profile).update_all(None).await;
        assert!(updated.current.is_empty(), "{updated:?}");
        let [kept] = updated.kept.as_slice() else {
            panic!("{updated:?}")
        };
        assert_eq!((kept.folder.as_str(), &kept.path), ("app", &clone));
        assert_eq!(
            kept.why,
            "dev.azure.com/acme/app/app has no account; connect it first"
        );
    }
}
