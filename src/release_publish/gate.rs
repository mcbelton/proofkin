//! The one gate every way to release goes through (#4742): the automatic flow, its bump's plan
//! run, `proofkin release publish` and the lead's `release_publish`. A protected repository is
//! released only with the permission its owner recorded on this boss.

use std::path::Path;

use anyhow::{Result, ensure};

use super::{GitHub, is_protected, release_role};
use crate::github::{Repo, RepoStore, valid_repo_slug};
use crate::profile::Profile;
use crate::repo_lessons::release_auto::Permission;

/// Why the gate refused, to tell it from GitHub's own failures.
#[derive(Debug)]
pub(crate) struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.0)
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

/// It keeps no answer: each check reads the permission from the store again, and
/// [`Gate::confirm`] the repository and the account's role from GitHub.
pub(crate) struct Gate<'a> {
    profile: &'a Profile,
    /// The linked folders whose permission counts; none for a repository that isn't linked.
    repos: Vec<Repo>,
    /// One of them had a permission at first, so it is protected whatever its name.
    kept: bool,
}

impl<'a> Gate<'a> {
    /// For the linked folder `repo`.
    pub(crate) fn of(profile: &'a Profile, repo: &Repo) -> Result<Self> {
        Self::new(profile, vec![repo.clone()])
    }

    /// For repository `slug` on `host`, by the folders linked to it.
    pub(crate) fn find(profile: &'a Profile, host: &str, slug: &str) -> Result<Self> {
        let mut repos = RepoStore::load(&profile.repos_path())?.repos;
        repos.retain(|repo| {
            repo.host.eq_ignore_ascii_case(host) && repo.slug.eq_ignore_ascii_case(slug)
        });
        Self::new(profile, repos)
    }

    fn new(profile: &'a Profile, repos: Vec<Repo>) -> Result<Self> {
        let mut gate = Self {
            profile,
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

    fn permissions(&self) -> Result<Vec<Permission>> {
        let mut found = Vec::new();
        for repo in &self.repos {
            found.extend(
                Permission::read(self.profile, repo)?
                    .filter(|p| p.host.eq_ignore_ascii_case(&repo.host)),
            );
        }
        Ok(found)
    }

    /// Whether releasing `slug` needs the owner's permission.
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
        ensure!(kept || !self.protects(slug), Refused(protected(slug)));
        Ok(())
    }

    /// Right before a tag or a publication: `slug` is still the repository the owner allowed,
    /// under the same name, and `api`'s account still has the role there. One that isn't
    /// protected costs no call.
    pub(crate) async fn confirm(&self, api: &dyn GitHub, slug: &str) -> Result<()> {
        self.check(slug)?;
        if !self.protects(slug) {
            return Ok(());
        }
        let refused = |why: String| Refused(format!("{}: {why}", protected(slug)));
        let role = release_role(api, slug)
            .await
            .map_err(|error| refused(format!("{error:#}")))?;
        // The owner may have taken it back while GitHub answered.
        let permissions = self.permissions()?;
        self.check_kept(slug, !permissions.is_empty())?;
        ensure!(
            permissions
                .iter()
                .any(|p| p.covers(&p.host, role.id) && p.repo.eq_ignore_ascii_case(&role.repo)),
            refused(format!(
                "GitHub answers with {} (repository {}) now, not with the repository and name \
                 its owner allowed",
                role.repo, role.id
            ))
        );
        ensure!(
            role.allowed,
            refused(format!(
                "the GitHub account this profile uses for {} has neither the admin nor the \
                 maintain role there now",
                role.repo
            ))
        );
        Ok(())
    }
}
