//! The one gate every way to release goes through (#4742): the automatic flow, its bump's plan
//! run, `proofkin release publish` and the lead's `release_publish`. A protected repository is
//! released only with the permission its owner recorded on this boss.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{GitHub, Role, is_protected, release_role};
use crate::github::{Repo, RepoStore, valid_repo_slug};
use crate::profile::Profile;
use crate::repo_account::github_account_for;
use crate::repo_lessons::release_auto::{Permission, audit_use};
use crate::store::{FileLock, write_atomic};

/// GitHub's id of the protected repository [`is_protected`] names, which a rename keeps.
pub(crate) const PROTECTED_ID: u64 = 1_458_032_726;
/// The same id as GitHub's GraphQL API gives it.
pub(crate) const PROTECTED_NODE: &str = "R_kgDOVufQVg";

fn on_github_com(host: &str) -> bool {
    host.eq_ignore_ascii_case("github.com")
}

/// Why the gate refused, to tell it from GitHub's own failures.
#[derive(Debug)]
pub(crate) struct Refused {
    why: String,
    /// GitHub didn't say what the repository and the role are now.
    pub(crate) unanswered: bool,
}

impl Refused {
    fn new(why: String) -> Self {
        Self {
            why,
            unanswered: false,
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.why)
    }
}

impl std::error::Error for Refused {}

/// How every refusal begins.
pub(crate) fn protected(slug: &str) -> String {
    let name = if is_protected(slug) {
        "mcbelton/proofkin"
    } else {
        slug
    };
    format!("releases of {name} are protected")
}

/// A repository whose releases were allowed once. It is kept when the permission goes, so that
/// neither a rename nor another link to it makes it an unprotected one.
#[derive(Deserialize, Serialize)]
struct Known {
    host: String,
    id: u64,
    /// Its name then, for whoever reads the file.
    repo: String,
}

fn known_path(profile: &Profile) -> PathBuf {
    profile.dir.join("protected-releases.json")
}

fn known(profile: &Profile) -> Result<Vec<Known>> {
    let path = known_path(profile);
    match std::fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// Whether repository `id` on `host` is protected by its id, whatever its name is now: the one
/// that always is, or one allowed once.
pub(crate) fn is_known(profile: &Profile, host: &str, id: u64) -> Result<bool> {
    if id == PROTECTED_ID && on_github_com(host) {
        return Ok(true);
    }
    let known = known(profile)?;
    Ok(known
        .iter()
        .any(|k| k.id == id && k.host.eq_ignore_ascii_case(host)))
}

/// Keeps the repository `role` is about as a protected one for good.
pub(crate) fn remember(profile: &Profile, host: &str, role: &Role) -> Result<()> {
    let path = known_path(profile);
    let _lock = FileLock::acquire(&path)?;
    let mut known = known(profile)?;
    // By the file alone: [`Gate::confirm`] asks GitHub about a new name only for a host in it.
    if known
        .iter()
        .any(|k| k.id == role.id && k.host.eq_ignore_ascii_case(host))
    {
        return Ok(());
    }
    known.push(Known {
        host: host.to_owned(),
        id: role.id,
        repo: role.repo.clone(),
    });
    write_atomic(&path, &serde_json::to_vec_pretty(&known)?)
}

/// It keeps no answer: each check reads the permission from the store again, and
/// [`Gate::confirm`] the repository and the account's role from GitHub.
pub(crate) struct Gate<'a> {
    profile: &'a Profile,
    host: String,
    /// The linked folders whose permission counts; none for a repository that isn't linked.
    repos: Vec<Repo>,
    /// One of them had a permission at first, so it is protected whatever its name.
    kept: bool,
}

impl<'a> Gate<'a> {
    /// For the linked folder `repo`.
    pub(crate) fn of(profile: &'a Profile, repo: &Repo) -> Result<Self> {
        Self::new(profile, &repo.host, vec![repo.clone()])
    }

    /// For repository `slug` on `host`, by the folders linked to it.
    pub(crate) fn find(profile: &'a Profile, host: &str, slug: &str) -> Result<Self> {
        let mut repos = RepoStore::load(&profile.repos_path())?.repos;
        repos.retain(|repo| {
            repo.host.eq_ignore_ascii_case(host) && repo.slug.eq_ignore_ascii_case(slug)
        });
        Self::new(profile, host, repos)
    }

    fn new(profile: &'a Profile, host: &str, repos: Vec<Repo>) -> Result<Self> {
        let mut gate = Self {
            profile,
            host: host.to_owned(),
            repos,
            kept: false,
        };
        gate.kept = !gate.permissions()?.is_empty();
        Ok(gate)
    }

    /// Where the profile keeps its state.
    pub(crate) fn dir(&self) -> &Path {
        &self.profile.dir
    }

    fn permissions(&self) -> Result<Vec<(&Repo, Permission)>> {
        let mut found = Vec::new();
        for repo in &self.repos {
            found.extend(
                Permission::read(self.profile, repo)?
                    .filter(|p| p.host.eq_ignore_ascii_case(&repo.host))
                    .map(|p| (repo, p)),
            );
        }
        Ok(found)
    }

    /// Whether releasing `slug` needs the owner's permission, by what this boss keeps alone:
    /// [`Self::confirm`] also asks GitHub which repository it is.
    pub(crate) fn protects(&self, slug: &str) -> bool {
        self.kept || is_protected(slug) || self.repos.iter().any(|repo| is_protected(&repo.slug))
    }

    /// Before any write: the owner's permission stands now, by the store alone.
    pub(crate) fn check(&self, slug: &str) -> Result<()> {
        ensure!(valid_repo_slug(slug), "invalid release repository {slug:?}");
        if self.protects(slug) {
            self.check_kept(slug, !self.permissions()?.is_empty())?;
        }
        Ok(())
    }

    /// [`Self::check`] by whether the store that the caller has locked keeps a permission.
    pub(crate) fn check_kept(&self, slug: &str, kept: bool) -> Result<()> {
        ensure!(kept || !self.protects(slug), Refused::new(protected(slug)));
        Ok(())
    }

    /// [`Self::check`] by the id GitHub's GraphQL API gave the repository it answered `slug`
    /// with: renamed, the protected one still needs its owner's permission. An answer without
    /// the id doesn't say which repository it is about.
    pub(crate) fn check_node(&self, slug: &str, node: Option<&str>) -> Result<()> {
        let node = node
            .filter(|node| !node.is_empty())
            .with_context(|| format!("GitHub didn't say which repository {slug} is"))?;
        let protected_one = node == PROTECTED_NODE && on_github_com(&self.host);
        ensure!(
            !protected_one || !self.permissions()?.is_empty(),
            Refused::new(format!(
                "{}: GitHub says it is the protected mcbelton/proofkin. Its owner can allow \
                 them with proofkin release auto on --repo {slug} --allow-protected",
                protected(slug)
            ))
        );
        Ok(())
    }

    /// Whether a repository on this host was allowed once, which any name there may be a new
    /// name of.
    pub(crate) fn may_be_renamed(&self) -> Result<bool> {
        let known = known(self.profile)?;
        Ok(known
            .iter()
            .any(|k| k.host.eq_ignore_ascii_case(&self.host)))
    }

    /// Fails once the profile reaches `slug` with another account than `api`'s, whose role says
    /// nothing about that one. An API that doesn't name its account isn't checked.
    fn check_account(&self, api: &dyn GitHub, slug: &str) -> Result<()> {
        let Some(used) = api.account() else {
            return Ok(());
        };
        let owner = self.profile.reload()?.account_profile()?;
        let now = github_account_for(&owner, &self.host, slug)?;
        ensure!(
            now.is_some_and(|(host, user)| host.eq_ignore_ascii_case(&used.host)
                && user.eq_ignore_ascii_case(&used.user)),
            Refused::new(format!(
                "{}: the GitHub account this profile uses for {slug} changed, and this release \
                 began with {}",
                protected(slug),
                used.user
            ))
        );
        Ok(())
    }

    /// Right before a tag or a publication, and at each look while the bump is under way:
    /// `slug` is still the repository the owner allowed, under the same name, and `api`'s
    /// account is still the profile's for it and has the role there. One that isn't protected
    /// costs no call, unless this host has a repository allowed once, which `slug` may be a new
    /// name of.
    pub(crate) async fn confirm(&self, api: &dyn GitHub, slug: &str) -> Result<()> {
        self.check(slug)?;
        let protects = self.protects(slug);
        if !protects && !self.may_be_renamed()? {
            return Ok(());
        }
        let refused = |why: String| Refused::new(format!("{}: {why}", protected(slug)));
        let role = match release_role(api, slug).await {
            Err(error) if protects => {
                return Err(Refused {
                    unanswered: true,
                    ..refused(format!("{error:#}"))
                }
                .into());
            }
            role => role?,
        };
        if !protects && !is_protected(&role.repo) && !is_known(self.profile, &self.host, role.id)? {
            return Ok(());
        }
        // The owner may have taken it back, or changed the account, while GitHub answered.
        let permissions = self.permissions()?;
        self.check_kept(slug, !permissions.is_empty())?;
        self.check_account(api, slug)?;
        let allowed = permissions
            .iter()
            .find(|(_, p)| p.covers(&p.host, role.id) && p.repo.eq_ignore_ascii_case(&role.repo));
        let Some((repo, permission)) = allowed else {
            return Err(refused(format!(
                "GitHub answers with {} (repository {}) now, not with the repository and name \
                 its owner allowed",
                role.repo, role.id
            ))
            .into());
        };
        ensure!(
            role.allowed,
            refused(format!(
                "the GitHub account this profile uses for {} has neither the admin nor the \
                 maintain role there now",
                role.repo
            ))
        );
        audit_use(self.profile, repo, permission)
    }
}
