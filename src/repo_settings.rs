//! What Settings shows of the owner's repositories (#2197), and its Change:
//!
//! - the owner's accounts, per host: the GitHub CLI's logins, the tokens kept for repositories,
//!   and the Azure CLI's account, each with the repositories mapped to it in
//!   `repo-accounts.json` (see [`crate::repo_account`]). Several accounts on one host are fine;
//! - each repository with its one account and its tracker (see [`crate::tracker::list`]);
//! - each tracker with the repositories mapped to it;
//! - the profile's GitHub account, as the default for linking new repositories on its host. A
//!   repository connected to no account is reached with it, but it isn't every repository's.
//!
//! Change sets a repository's account once it reaches the repository again, as Connect checks it
//! ([`change_account`]), and its tracker as `proofkin tracker link <tracker> --repo` maps it,
//! with the same privacy guard ([`crate::tracker::link_repo`]).
//!
//! A repository also saves whether its merges and its sign-offs stay with its owner (#4620, see
//! [`crate::owner_keeps`]), in the owner's `repo-settings.json` ([`RepoKeeps`]). It holds for
//! every plan that works in it, in a project or not.
//!
//! A linked repository's merges may also wait for a worker's review of the head
//! ([`merge_after_review`], #4770).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::gh_auth::GhAccount;
use crate::inbox::repos::{InboxRepos, RepoChange, RepoSettings as InboxSettings};
use crate::owner_keeps::{KeepsChange, OwnerKeeps};
use crate::profile::Profile;
use crate::project::{StepRepo, same_host};
use crate::repo_account::{
    AZURE_HOST, Cli, CredentialStore, Reach, RepoAccount, RepoAccounts, RepoHost, RepoRef,
};
pub use crate::repo_lessons::merge_review::{
    Change as MergeAfterReviewChange, Settings as MergeAfterReview,
};
use crate::tracker::ListedTracker;

/// The profile's GitHub account: the default for linking new repositories on its host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DefaultAccount {
    pub host: String,
    pub user: String,
}

/// One of the owner's accounts on a host, and the repositories mapped to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    /// `gh-auth`, `github-token`, `az-login` or `azure-token`.
    pub kind: &'static str,
    /// The gh or az login; for a token, the repository it is kept for.
    pub login: String,
    /// The account in words.
    pub label: String,
    /// Whether the GitHub CLI or the Azure CLI has it signed in on this computer now; none for a
    /// token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    /// Whether it is the profile's GitHub account, the default for new repositories on its host.
    pub default: bool,
    /// The repositories mapped to it (`host/owner/repo`).
    pub repos: Vec<String>,
}

/// The owner's accounts on one host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostAccounts {
    pub host: String,
    /// `GitHub` or `Azure DevOps`.
    pub service: &'static str,
    pub accounts: Vec<Account>,
}

/// A repository, its one account and its tracker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoRow {
    /// `host/owner/repo`.
    pub repo: String,
    pub host: String,
    pub slug: String,
    /// The folder it is linked as on this profile, if it is linked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The account mapped to it, as Change takes one; none when it is connected to none.
    pub account: Option<RepoAccount>,
    /// That account in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    /// Connected to none, it is reached with the profile's GitHub account, on its host.
    pub by_default: bool,
    /// Its tracker: `own`, `off`, `host/owner/repo`, `ado:…`, the profile's link it falls to
    /// (`tracker`), or `none`.
    pub tracker: String,
    /// Whether that tracker is a mapping of its own.
    pub tracker_mapped: bool,
    /// Whether its merges wait for a worker's review, and how long (#4770), as
    /// `merge_after_peer_review` and `peer_review_limit_minutes`. None where they can't, as it
    /// isn't linked on this profile or isn't on GitHub, and where that can't be read.
    #[serde(flatten)]
    pub merge_after_review: Option<MergeAfterReview>,
}

/// What Settings shows of the owner's repositories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepoSettings {
    pub default: Option<DefaultAccount>,
    pub hosts: Vec<HostAccounts>,
    pub repos: Vec<RepoRow>,
    pub trackers: Vec<ListedTracker>,
}

/// Whether the owner of `profile` connected a repository on Azure Repos: Settings asks the
/// Azure CLI who is signed in only then.
pub fn has_azure(profile: &Profile) -> Result<bool> {
    let owner = profile.account_profile()?;
    Ok(RepoAccounts::load(&owner.dir)?
        .accounts
        .iter()
        .any(|c| c.repo.host_kind() == RepoHost::AzureRepos))
}

fn kind(account: &RepoAccount) -> &'static str {
    match account {
        RepoAccount::GhAuth { .. } => "gh-auth",
        RepoAccount::GithubToken => "github-token",
        RepoAccount::AzLogin { .. } => "az-login",
        RepoAccount::AzureToken => "azure-token",
    }
}

/// Whether `a` and `b` are the same repository, in any case.
pub fn same_repo(a: &RepoRef, b: &RepoRef) -> bool {
    a.host.eq_ignore_ascii_case(&b.host) && a.slug.eq_ignore_ascii_case(&b.slug)
}

/// The accounts on each host, built up in the order they are met.
#[derive(Default)]
struct Hosts(Vec<HostAccounts>);

impl Hosts {
    /// The account `kind` `login` on `host`, added with `label` if it isn't there yet.
    fn account(
        &mut self,
        host: &str,
        kind: &'static str,
        login: &str,
        label: String,
    ) -> &mut Account {
        let at = match self
            .0
            .iter()
            .position(|h| h.host.eq_ignore_ascii_case(host))
        {
            Some(at) => at,
            None => {
                self.0.push(HostAccounts {
                    host: host.to_ascii_lowercase(),
                    service: match RepoHost::of_host(host) {
                        RepoHost::Github => "GitHub",
                        RepoHost::AzureRepos => "Azure DevOps",
                    },
                    accounts: Vec::new(),
                });
                self.0.len() - 1
            }
        };
        let accounts = &mut self.0[at].accounts;
        let found = accounts
            .iter()
            .position(|a| a.kind == kind && a.login.eq_ignore_ascii_case(login));
        let at = match found {
            Some(at) => at,
            None => {
                accounts.push(Account {
                    kind,
                    login: login.to_owned(),
                    label,
                    signed_in: None,
                    default: false,
                    repos: Vec::new(),
                });
                accounts.len() - 1
            }
        };
        &mut accounts[at]
    }
}

/// What Settings shows of `profile`'s repositories, with `gh` the accounts the GitHub CLI has
/// signed in and `az` the Azure CLI's user, if it is signed in.
pub fn read(profile: &Profile, gh: &[GhAccount], az: Option<&str>) -> Result<RepoSettings> {
    let owner = profile.account_profile()?;
    let kept = RepoAccounts::load(&owner.dir)?;
    let listed = crate::tracker::list(profile)?;
    let linked = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    let default = profile
        .github_account()
        .map(|(host, user)| DefaultAccount { host, user });
    let gh_signed_in = |host: &str, login: &str| {
        gh.iter()
            .any(|a| a.host.eq_ignore_ascii_case(host) && a.login.eq_ignore_ascii_case(login))
    };

    let mut hosts = Hosts::default();
    if let Some(d) = &default {
        let account = hosts.account(
            &d.host,
            "gh-auth",
            &d.user,
            format!("gh auth account {} on {}", d.user, d.host),
        );
        account.default = true;
        account.signed_in = Some(gh_signed_in(&d.host, &d.user));
    }
    for a in gh {
        let label = format!("gh auth account {} on {}", a.login, a.host);
        hosts.account(&a.host, "gh-auth", &a.login, label).signed_in = Some(true);
    }
    if let Some(user) = az {
        let label = format!("az login account {user}");
        hosts.account(AZURE_HOST, "az-login", user, label).signed_in = Some(true);
    }
    for connected in &kept.accounts {
        let repo = &connected.repo;
        let label = connected.account.describe(repo);
        let login = match &connected.account {
            RepoAccount::GhAuth { user } | RepoAccount::AzLogin { user } => user.clone(),
            RepoAccount::GithubToken | RepoAccount::AzureToken => repo.to_string(),
        };
        let account = hosts.account(&repo.host, kind(&connected.account), &login, label);
        if account.signed_in.is_none() {
            account.signed_in = match &connected.account {
                RepoAccount::GhAuth { user } => Some(gh_signed_in(&repo.host, user)),
                RepoAccount::AzLogin { user } => Some(az == Some(user.as_str())),
                RepoAccount::GithubToken | RepoAccount::AzureToken => None,
            };
        }
        account.repos.push(repo.to_string());
    }

    let repos = listed
        .repos
        .into_iter()
        .map(|row| {
            let (host, slug) = row.repo.split_once('/').unwrap_or((&row.repo, ""));
            let repo = RepoRef {
                host: host.to_owned(),
                slug: slug.to_owned(),
            };
            let account = kept
                .accounts
                .iter()
                .find(|c| same_repo(&c.repo, &repo))
                .map(|c| c.account.clone());
            let by_default = account.is_none()
                && repo.host_kind() == RepoHost::Github
                && default
                    .as_ref()
                    .is_some_and(|d| d.host.eq_ignore_ascii_case(&repo.host));
            let link = linked
                .iter()
                .find(|l| l.host.eq_ignore_ascii_case(host) && l.slug.eq_ignore_ascii_case(slug));
            RepoRow {
                folder: link.map(|l| l.name.clone()),
                merge_after_review: link
                    .filter(|_| repo.host_kind() == RepoHost::Github)
                    .and_then(|l| MergeAfterReview::read(profile, l).ok()),
                account_label: account.as_ref().map(|a| a.describe(&repo)),
                account,
                by_default,
                host: repo.host,
                slug: repo.slug,
                repo: row.repo,
                tracker: row.tracker,
                tracker_mapped: row.mapped,
            }
        })
        .collect();
    Ok(RepoSettings {
        default,
        hosts: hosts.0,
        repos,
        trackers: listed.trackers,
    })
}

/// Settings' Change of `repo`'s account (a linked repository's folder, `host/owner/repo`, or an
/// Azure Repos URL): the account must reach the repository again, as Connect checks it, with
/// `token` for a token account. One that can't is refused, saying why, and the repository keeps
/// the account it had. Kept in the `repo-accounts.json` of `profile`'s owner.
pub async fn change_account(
    profile: &Profile,
    repo: &str,
    account: RepoAccount,
    token: Option<&str>,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<(RepoRef, Reach)> {
    let owner = profile.account_profile()?;
    let default_host = profile.github_account().map_or_else(
        || crate::github::default_host().to_owned(),
        |(host, _)| host,
    );
    let repo = crate::tracker::parse_repository(profile, repo, &default_host)?;
    let reach = crate::repo_account::connect(&owner.dir, &repo, account, token, store, cli).await?;
    Ok((repo, reach))
}

/// A repository that keeps its merges or its sign-offs with its owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeptRepo {
    repo: RepoRef,
    keeps: OwnerKeeps,
}

/// The owner's `repo-settings.json`: the repositories that keep their merges or sign-offs with
/// their owner. The boss's setting holds for one that isn't in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoKeeps {
    // Required: a file without it can't be read as one that keeps nothing.
    repos: Vec<KeptRepo>,
}

impl RepoKeeps {
    pub fn path(profile_dir: &Path) -> PathBuf {
        profile_dir.join("repo-settings.json")
    }

    /// Those saved in `profile_dir`: none when there is no such file.
    pub fn load(profile_dir: &Path) -> Result<Self> {
        let path = Self::path(profile_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.repos.is_empty()
    }

    /// The repositories in it, each with what it keeps.
    pub fn all(&self) -> impl Iterator<Item = (&RepoRef, OwnerKeeps)> {
        self.repos.iter().map(|kept| (&kept.repo, kept.keeps))
    }

    /// What `repo` keeps with its owner.
    pub fn get(&self, repo: &RepoRef) -> OwnerKeeps {
        self.all()
            .find(|(kept, _)| same_repo(kept, repo))
            .map(|(_, keeps)| keeps)
            .unwrap_or_default()
    }

    /// Those that `repos` name, each with what it keeps. One whose host isn't known names the
    /// repository of its slug on any host.
    pub fn of<'a>(
        &self,
        repos: impl IntoIterator<Item = &'a StepRepo>,
    ) -> Vec<(&RepoRef, OwnerKeeps)> {
        let repos: Vec<&StepRepo> = repos.into_iter().collect();
        self.all()
            .filter(|(kept, _)| {
                repos.iter().any(|repo| {
                    repo.slug.eq_ignore_ascii_case(&kept.slug)
                        && repo
                            .host
                            .as_deref()
                            .is_none_or(|host| same_host(host, &kept.host))
                })
            })
            .collect()
    }

    /// Makes `change` to what `repo` keeps, and returns it. One that keeps nothing is left out.
    fn set(&mut self, repo: &RepoRef, change: KeepsChange) -> OwnerKeeps {
        let keeps = change.apply(self.get(repo));
        self.repos.retain(|kept| !same_repo(&kept.repo, repo));
        if !keeps.is_unset() {
            self.repos.push(KeptRepo {
                repo: repo.clone(),
                keeps,
            });
            self.repos.sort_by_key(|kept| kept.repo.to_string());
        }
        keeps
    }
}

/// A repository whose [`OwnerKeeps`] was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeepsChanged {
    pub repo: RepoRef,
    pub keeps: OwnerKeeps,
    /// Whether the owner has it connected or linked. A folder of only a peer's may still be
    /// linked to one they haven't, but its name may also be misspelled.
    pub known: bool,
}

/// Makes `change` to what repository `input` (as `proofkin inbox repo list` shows it, a linked
/// repository's folder, `host/owner/repo` or its URL) keeps with the owner of `profile`. It
/// needn't be connected. Nothing is saved over a file that can't be read.
pub fn change_keeps(profile: &Profile, input: &str, change: KeepsChange) -> Result<KeepsChanged> {
    let owner = profile.account_profile()?;
    let accounts = RepoAccounts::load(&owner.dir)?;
    let repo = match crate::inbox::repos::named(&accounts, input) {
        Ok(repo) => repo,
        Err(_) => {
            let default_host = owner.github_account().map_or_else(
                || crate::github::default_host().to_owned(),
                |(host, _)| host,
            );
            let named = crate::tracker::parse_repository(&owner, input, &default_host)?;
            // As a linked folder has it, or the setting would never apply there.
            RepoRef {
                host: crate::github::canonical_host(&named.host),
                ..named
            }
        }
    };
    let known = accounts
        .accounts
        .iter()
        .any(|connected| same_repo(&connected.repo, &repo))
        || crate::github::RepoStore::load(&owner.repos_path())?
            .repos
            .iter()
            .any(|linked| {
                same_host(&linked.host, &repo.host) && linked.slug.eq_ignore_ascii_case(&repo.slug)
            });
    let (keeps, ()) = save_keeps(&owner.dir, &repo, change, |save| save())?;
    Ok(KeepsChanged { repo, keeps, known })
}

/// Makes `change` to the Inbox settings of the connected repository `name` in `profile`, and
/// `keeps` to what it keeps with its owner: both, or neither on an error.
pub fn change_repo(
    profile: &Profile,
    name: &str,
    change: RepoChange,
    keeps: KeepsChange,
) -> Result<InboxSettings> {
    let accounts = RepoAccounts::load(&profile.dir)?;
    let repo = crate::inbox::repos::named(&accounts, name)?;
    if keeps.is_empty() {
        return crate::inbox::repos::set(profile, &repo, change);
    }
    let owner = profile.account_profile()?;
    let (_, set) = save_keeps(&owner.dir, &repo, keeps, |save| {
        InboxRepos::update(profile, |inbox| {
            let set = inbox.set(&accounts, &repo, change)?.clone();
            save()?;
            Ok(set)
        })
    })?;
    Ok(set)
}

/// Makes `change` to what `repo` keeps in the settings in `dir`, and returns it with what `write`
/// does. `write` saves the change with its argument; when it fails after that, the settings go
/// back to what they were.
fn save_keeps<T>(
    dir: &Path,
    repo: &RepoRef,
    change: KeepsChange,
    write: impl FnOnce(&mut dyn FnMut() -> Result<()>) -> Result<T>,
) -> Result<(OwnerKeeps, T)> {
    let path = RepoKeeps::path(dir);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let before = RepoKeeps::load(dir)?;
    let mut after = before.clone();
    let keeps = after.set(repo, change);
    let save =
        |kept: &RepoKeeps| crate::store::write_atomic(&path, &serde_json::to_vec_pretty(kept)?);
    let mut saved = false;
    let written = write(&mut || {
        save(&after)?;
        saved = true;
        Ok(())
    });
    match written {
        Ok(value) => Ok((keeps, value)),
        Err(e) if saved => {
            save(&before)
                .with_context(|| format!("putting {} back after: {e:#}", path.display()))?;
            Err(e)
        }
        Err(e) => Err(e),
    }
}

/// What `repo` keeps with the owner of `profile`, in words, or that it couldn't be read.
pub fn describe_keeps(profile: &Profile, repo: &RepoRef) -> String {
    let kept = profile
        .account_profile()
        .and_then(|owner| RepoKeeps::load(&owner.dir));
    match kept {
        Ok(kept) => kept.get(repo).describe(),
        Err(_) => UNREADABLE.to_owned(),
    }
}

/// What the commands say of repositories' settings that can't be read.
pub const UNREADABLE: &str = "merges and sign-offs: owner, as the repositories' settings (repo-settings.json) couldn't be \
     read";

/// Whether the pull requests of repository `slug` on `host` merge only after a worker reviewed
/// the head, and how long they wait for it (#4770). One that isn't linked to `profile` has no
/// setting: its merges don't wait.
pub fn merge_after_review(profile: &Profile, host: &str, slug: &str) -> Result<MergeAfterReview> {
    linked(profile, host, slug)?.map_or_else(
        || Ok(MergeAfterReview::default()),
        |repo| MergeAfterReview::read(profile, &repo),
    )
}

/// Repository `slug` on `host` as `profile` links it, the first of its folders.
pub(crate) fn linked(
    profile: &Profile,
    host: &str,
    slug: &str,
) -> Result<Option<crate::github::Repo>> {
    let linked = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    Ok(linked
        .into_iter()
        .find(|l| l.host.eq_ignore_ascii_case(host) && l.slug.eq_ignore_ascii_case(slug)))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::owner_keeps::{DelegateKept, MergeKept};
    use crate::profile::GithubAuth;
    use crate::repo_account::Connected;
    use crate::tracker::{RepoTrackers, TrackerRef};

    /// A profile signed in to github.com as alice.
    fn profile(dir: &Path) -> Profile {
        let mut profile = Profile::open_in(dir, "boss").unwrap();
        profile.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        profile
    }

    fn repo(host: &str, slug: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: slug.into(),
        }
    }

    fn connect(profile: &Profile, repo: RepoRef, account: RepoAccount) {
        let mut accounts = RepoAccounts::load(&profile.dir).unwrap();
        accounts.accounts.push(Connected { repo, account });
        crate::store::write_atomic(
            &RepoAccounts::path(&profile.dir),
            &serde_json::to_vec_pretty(&accounts).unwrap(),
        )
        .unwrap();
    }

    fn gh_account(host: &str, login: &str) -> GhAccount {
        GhAccount {
            login: login.into(),
            host: host.into(),
            active: false,
            scopes: Vec::new(),
        }
    }

    fn account<'a>(settings: &'a RepoSettings, host: &str, login: &str) -> &'a Account {
        settings
            .hosts
            .iter()
            .find(|h| h.host == host)
            .and_then(|h| h.accounts.iter().find(|a| a.login == login))
            .unwrap_or_else(|| panic!("no account {login} on {host}: {settings:#?}"))
    }

    fn row<'a>(settings: &'a RepoSettings, name: &str) -> &'a RepoRow {
        settings
            .repos
            .iter()
            .find(|r| r.repo == name)
            .unwrap_or_else(|| panic!("no repository {name}: {settings:#?}"))
    }

    /// A store that is never written to: no change here keeps a token.
    struct NoStore;

    impl CredentialStore for NoStore {
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }

        fn set(&self, key: &str, _: &str) -> Result<()> {
            panic!("nothing should be kept for {key}")
        }

        fn delete(&self, key: &str) -> Result<()> {
            panic!("nothing should be deleted for {key}")
        }
    }

    /// The tests' fake gh (`tests/fixtures/repo_account_gh.cjs`), which has signed in
    /// `signed_in` (`{host: {login: token}}`).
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

    #[test]
    fn a_repository_saves_what_stays_with_its_owner_until_it_goes_back_to_the_bosss_setting() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path());
        let azure = repo("dev.azure.com", "acme/Shop App/api");
        connect(&profile, azure.clone(), RepoAccount::AzureToken);
        let owner = KeepsChange {
            merge: Some(MergeKept::Owner),
            delegate: None,
        };
        let off = KeepsChange {
            merge: None,
            delegate: Some(DelegateKept::Off),
        };

        // A connected one by the name the commands show, any other by its host and name.
        let api = change_keeps(&profile, "dev.azure.com/acme/Shop App/api", owner).unwrap();
        assert_eq!((&api.repo, api.known), (&azure, true));
        let web = change_keeps(&profile, "acme/web", off).unwrap();
        assert_eq!(web.repo, repo("github.com", "acme/web"));
        assert!(!web.known, "neither connected nor linked");
        let web = change_keeps(&profile, "https://github.com/Acme/Web", owner).unwrap();
        assert!(web.keeps.merge_owner && web.keeps.delegate_off, "one entry");
        let kept = RepoKeeps::load(&profile.dir).unwrap();
        assert_eq!(kept.all().count(), 2);
        assert_eq!(
            describe_keeps(&profile, &azure),
            "merges: owner; sign-offs: the boss's setting"
        );
        assert!(
            change_keeps(&profile, "web", owner).is_err(),
            "no such folder"
        );

        // A digital worker's plans go by its owner's.
        let mut worker = Profile::open_in(dir.path(), "worker").unwrap();
        worker.config.owner = Some("boss".into());
        assert_eq!(
            describe_keeps(&worker, &repo("github.com", "acme/web")),
            "merges: owner; sign-offs: owner"
        );

        let back = KeepsChange {
            merge: Some(MergeKept::Default),
            delegate: Some(DelegateKept::Default),
        };
        for name in ["dev.azure.com/acme/Shop App/api", "acme/web"] {
            assert!(change_keeps(&profile, name, back).unwrap().keeps.is_unset());
        }
        assert!(RepoKeeps::load(&profile.dir).unwrap().is_empty());
    }

    #[test]
    fn a_www_github_com_url_sets_what_a_folder_linked_to_that_repository_keeps() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path());
        let owner = KeepsChange {
            merge: Some(MergeKept::Owner),
            delegate: None,
        };
        let url = "https://www.github.com/acme/web";
        let set = change_keeps(&profile, url, owner).unwrap();
        assert_eq!(set.repo, repo("github.com", "acme/web"));
        let (host, slug) = crate::github::parse_link(url, "github.com").unwrap();
        let linked = StepRepo {
            host: Some(host),
            slug,
        };
        let kept = RepoKeeps::load(&profile.dir).unwrap();
        assert_eq!(kept.of([&linked]).len(), 1);

        connect(
            &profile,
            repo("github.com", "acme/web"),
            RepoAccount::GhAuth { user: "bob".into() },
        );
        assert!(change_keeps(&profile, url, owner).unwrap().known);
        assert_eq!(RepoKeeps::load(&profile.dir).unwrap().all().count(), 1);
    }

    #[test]
    fn a_change_never_overwrites_repository_settings_that_cant_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path());
        let path = RepoKeeps::path(&profile.dir);
        // One without `repos` isn't one that keeps nothing.
        for damaged in ["{\"repos\": [", "{\"repositories\": []}", "{}"] {
            std::fs::write(&path, damaged).unwrap();
            let change = KeepsChange {
                merge: Some(MergeKept::Default),
                delegate: None,
            };
            assert!(change_keeps(&profile, "acme/web", change).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
            let shown = describe_keeps(&profile, &repo("github.com", "acme/web"));
            assert_eq!(shown, UNREADABLE);
        }
    }

    #[test]
    fn a_change_of_both_a_repositorys_inbox_settings_and_what_it_keeps_saves_both_or_neither() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path());
        let web = repo("github.com", "acme/web");
        let bob = RepoAccount::GhAuth { user: "bob".into() };
        connect(&profile, web.clone(), bob);
        let on = RepoChange {
            on: Some(true),
            ..RepoChange::default()
        };
        let owner = KeepsChange {
            merge: Some(MergeKept::Owner),
            delegate: None,
        };
        let path = RepoKeeps::path(&profile.dir);
        std::fs::write(&path, "{\"repos\": [").unwrap();
        assert!(change_repo(&profile, "acme/web", on.clone(), owner).is_err());
        assert_eq!(InboxRepos::load(&profile).unwrap().get(&web), None);

        std::fs::remove_file(&path).unwrap();
        let refused = RepoChange {
            description: Some("two\nlines".into()),
            ..on.clone()
        };
        assert!(change_repo(&profile, "acme/web", refused, owner).is_err());
        assert!(RepoKeeps::load(&profile.dir).unwrap().is_empty());

        assert!(change_repo(&profile, "acme/web", on, owner).unwrap().on);
        let kept = RepoKeeps::load(&profile.dir).unwrap();
        assert!(kept.get(&web).merge_owner);

        // The Inbox's settings couldn't be written after those were.
        let back = KeepsChange {
            merge: Some(MergeKept::Default),
            delegate: None,
        };
        let failed = save_keeps(&profile.dir, &web, back, |save| -> Result<()> {
            save()?;
            assert!(RepoKeeps::load(&profile.dir)?.is_empty());
            anyhow::bail!("the disk is full")
        });
        assert_eq!(failed.unwrap_err().to_string(), "the disk is full");
        assert_eq!(RepoKeeps::load(&profile.dir).unwrap(), kept);
    }

    /// Issue #4770: a repository linked as several folders has one setting to merge only after a
    /// review, which its merges and its row in Settings go by: changed for any of its folders, and
    /// not undone by one linked later. A repository that isn't linked shows none.
    #[test]
    fn a_repository_linked_as_several_folders_has_one_setting_to_merge_after_a_review() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path());
        let bob = RepoAccount::GhAuth { user: "bob".into() };
        connect(&profile, repo("github.com", "acme/away"), bob);
        let folder = |name: &str| crate::github::Repo {
            name: name.into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: dir.path().join(name),
            branch: "main".into(),
        };
        let link = |names: &[&str]| {
            let repos = names.iter().map(|name| folder(name)).collect();
            let store = crate::github::RepoStore { repos };
            store.save(&profile.repos_path()).unwrap();
        };
        let change = |name: &str, on: Option<bool>, minutes: Option<u32>| {
            let by = crate::repo_lessons::By {
                name: "boss".into(),
                id: "id".into(),
            };
            MergeAfterReviewChange {
                merge_after_peer_review: on,
                peer_review_limit_minutes: minutes.and_then(std::num::NonZeroU32::new),
            }
            .save(&profile, &folder(name), &by, "the command line")
            .unwrap()
        };
        let now = || {
            let merges = merge_after_review(&profile, "GitHub.com", "Acme/App").unwrap();
            let shown = read(&profile, &[], None).unwrap();
            assert_eq!(row(&shown, "github.com/acme/away").merge_after_review, None);
            let shown = serde_json::to_value(row(&shown, "github.com/acme/app")).unwrap();
            let minutes = merges.peer_review_limit_minutes.get();
            assert_eq!(
                shown["merge_after_peer_review"],
                merges.merge_after_peer_review
            );
            assert_eq!(shown["peer_review_limit_minutes"], minutes);
            (merges.merge_after_peer_review, minutes)
        };

        link(&["app", "copy"]);
        assert_eq!(now(), (false, 60));
        let saved = change("copy", Some(true), None);
        assert!(saved.merge_after_peer_review);
        assert_eq!(now(), (true, 60));
        link(&["later", "app", "copy"]);
        assert_eq!(now(), (true, 60), "one linked later has it too");
        change("later", None, Some(15));
        assert_eq!(now(), (true, 15));
        link(&["later", "copy"]);
        assert_eq!(now(), (true, 15));
        change("later", Some(false), None);
        assert_eq!(now(), (false, 15));
        link(&["newest", "later", "copy"]);
        let saved = change("newest", Some(true), None);
        assert_eq!(saved.peer_review_limit_minutes.get(), 15);
        assert_eq!(now(), (true, 15), "one linked later keeps the limit");
    }

    /// Issue #4770: an older version drops the fields it doesn't know when it writes a linked
    /// repository's own file. The setting isn't there, so its merges still wait for a review once
    /// the boss is upgraded again.
    #[test]
    fn a_repositorys_file_an_older_version_wrote_leaves_the_review_setting_on() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(dir.path());
        let app = crate::github::Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: dir.path().join("app"),
            branch: "main".into(),
        };
        let store = crate::github::RepoStore {
            repos: vec![app.clone()],
        };
        store.save(&profile.repos_path()).unwrap();
        let by = crate::repo_lessons::By {
            name: "boss".into(),
            id: "id".into(),
        };
        let on = MergeAfterReviewChange {
            merge_after_peer_review: Some(true),
            peer_review_limit_minutes: None,
        };
        on.save(&profile, &app, &by, "the command line").unwrap();
        let lessons = profile.dir.join("repo-lessons");
        std::fs::create_dir_all(&lessons).unwrap();
        let older = r#"{"repository": "github.com/acme/app"}"#;
        std::fs::write(lessons.join("app.json"), older).unwrap();
        let now = merge_after_review(&profile, "github.com", "acme/app").unwrap();
        assert!(now.merge_after_peer_review);
    }

    #[test]
    fn one_account_mapped_to_two_repositories_shows_both_under_it_and_the_default_only_for_new_ones()
     {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir.path().join("profiles"));
        let bob = RepoAccount::GhAuth { user: "bob".into() };
        connect(&profile, repo("github.com", "octo/app"), bob.clone());
        connect(&profile, repo("github.com", "octo/site"), bob.clone());
        // A repository mapped to a tracker but connected to no account.
        RepoTrackers::update(&profile, |trackers| {
            trackers.map(repo("github.com", "octo/scratch"), TrackerRef::Off, None);
            Ok(())
        })
        .unwrap();
        let gh = [
            gh_account("github.com", "alice"),
            gh_account("github.com", "bob"),
        ];

        let settings = read(&profile, &gh, None).unwrap();
        assert_eq!(
            settings.default,
            Some(DefaultAccount {
                host: "github.com".into(),
                user: "alice".into()
            })
        );
        assert_eq!(settings.hosts.len(), 1, "{settings:#?}");
        let shared = account(&settings, "github.com", "bob");
        assert_eq!(
            shared.repos,
            ["github.com/octo/app", "github.com/octo/site"]
        );
        assert_eq!((shared.kind, shared.signed_in), ("gh-auth", Some(true)));
        assert!(!shared.default);
        // The profile's account is the default for new repositories, not every repository's.
        let alice = account(&settings, "github.com", "alice");
        assert!(alice.default);
        assert!(alice.repos.is_empty(), "{alice:?}");

        for name in ["github.com/octo/app", "github.com/octo/site"] {
            let r = row(&settings, name);
            assert_eq!(r.account.as_ref(), Some(&bob), "{name}");
            assert_eq!(
                r.account_label.as_deref(),
                Some("gh auth account bob on github.com")
            );
            assert!(!r.by_default);
        }
        let scratch = row(&settings, "github.com/octo/scratch");
        assert_eq!(scratch.account, None);
        assert!(scratch.by_default, "reached with the default account");
        assert_eq!(
            (scratch.tracker.as_str(), scratch.tracker_mapped),
            ("off", true)
        );

        let wire = serde_json::to_value(&settings).unwrap();
        let app = wire["repos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["repo"] == "github.com/octo/app")
            .unwrap();
        assert_eq!(
            app["account"],
            json!({ "kind": "gh-auth", "user": "bob" }),
            "the account as Change takes it"
        );
    }

    #[tokio::test]
    async fn change_is_refused_for_an_account_without_access_and_keeps_the_one_it_had() {
        let dir = tempfile::tempdir().unwrap();
        let profile = profile(&dir.path().join("profiles"));
        let gh = fake_gh(
            dir.path(),
            json!({ "github.com": { "octo": "gh-octo-token", "mallory": "gh-mallory-token" } }),
        );
        let octo = RepoAccount::GhAuth {
            user: "octo".into(),
        };
        let (app, reach) = change_account(&profile, "octo/app", octo.clone(), None, &NoStore, &gh)
            .await
            .unwrap();
        assert_eq!(app, repo("github.com", "octo/app"));
        assert_eq!(reach.permission, crate::repo_access::RepoPermission::Write);

        // GitHub refuses mallory's token for the repository.
        let mallory = RepoAccount::GhAuth {
            user: "mallory".into(),
        };
        let err = change_account(&profile, "octo/app", mallory, None, &NoStore, &gh)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("GitHub refused gh auth account mallory on github.com")
                && err.contains("its token is wrong, expired or revoked"),
            "{err}"
        );
        // gh hasn't signed carol in.
        let carol = RepoAccount::GhAuth {
            user: "carol".into(),
        };
        let err = change_account(&profile, "github.com/octo/app", carol, None, &NoStore, &gh)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no GitHub CLI token for carol on github.com")
                && err.contains("gh auth login --hostname github.com"),
            "{err}"
        );
        // An account that can't see the repository at all.
        let err = change_account(&profile, "octo/other", octo.clone(), None, &NoStore, &gh)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("can't see github.com/octo/other"), "{err}");

        let kept = RepoAccounts::load(&profile.dir).unwrap();
        assert_eq!(kept.accounts.len(), 1, "{kept:?}");
        assert_eq!(kept.get(&app), Some(&octo), "it keeps the account it had");
        let settings = read(&profile, &[], None).unwrap();
        assert_eq!(row(&settings, "github.com/octo/app").account, Some(octo));
    }
}
