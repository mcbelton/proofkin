//! Publishing a release (`proofkin release publish`): tags a commit of a repository's
//! default branch, waits for the workflows the tag starts, checks the release they made
//! against its `SHA256SUMS` and sets its title, notes and **Latest**.
//!
//! The commit is the default branch's head (the version bump's merge commit) unless one is
//! named, and its CI must be green: GitHub's combined check status on it is a success, which
//! holds it for a failed or unfinished check run such as the Windows tests' or the UX
//! check's. A commit that has the UX check's workflow ([`UX_WORKFLOW`]) also needs a run of
//! it on that commit, and its latest run must have passed (#1753). Nothing is tagged when the
//! tag already exists, CI isn't green or the UX check hasn't passed. The annotated tag is
//! made through GitHub's API as the profile's GitHub account, so the workflows run as for
//! a pushed tag. Everything is read and written with the profile's GitHub sign-in, as the
//! tracker does ([`crate::tracker::GhApi`]).

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::evidence::sha256_hex;
use crate::github::Repo;
use crate::profile::Profile;
use crate::release_notes::failure;
use crate::repo_account::{Cli, RepoRef, github_for};
use crate::repo_lessons::release_auto::owners_own;
use crate::tracker::{Api, GhApi};

mod gate;

pub(crate) use gate::{Gate, Refused, is_known, protected, remember};
#[cfg(test)]
pub(crate) use gate::{PROTECTED_ID, PROTECTED_NODE};

/// How often the workflows the tag starts are read while waiting.
pub const POLL: Duration = Duration::from_secs(30);
/// How long one asset's download may take.
const DOWNLOAD_WAIT: Duration = Duration::from_secs(10 * 60);
/// The checksum file a release may have, as `sha256sum` writes it.
pub const SUMS: &str = "SHA256SUMS";

/// Applies to the requested name, GitHub's canonical name and saved release targets. Whether
/// one may be released is the [`Gate`]'s to say.
pub(crate) fn is_protected(slug: &str) -> bool {
    slug.to_ascii_lowercase().trim_end_matches(".git") == "mcbelton/proofkin"
}

/// What GitHub says of a repository and of the account that asked (#4742).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Role {
    /// GitHub's id of the repository, which a rename keeps and a new repository never reuses.
    pub id: u64,
    /// Its name now, whatever old name or alias asked for it.
    pub repo: String,
    /// Whether the account has the admin or the maintain role there.
    pub allowed: bool,
}

/// Reads `slug` from GitHub as `api`'s account. A failed or unclear answer is an error, never
/// a role.
pub async fn release_role(api: &dyn GitHub, slug: &str) -> Result<Role> {
    ensure!(
        crate::github::valid_repo_slug(slug),
        "invalid release repository {slug:?}"
    );
    let checking = || format!("couldn't check the GitHub account's role on {slug}");
    let answer = api
        .rest("GET", &format!("repos/{slug}"), None)
        .await
        .with_context(checking)?;
    let read = || -> Result<Role> {
        let id = answer["id"].as_u64().filter(|id| *id > 0);
        let repo = answer["full_name"]
            .as_str()
            .filter(|name| crate::github::valid_repo_slug(name));
        let role = |name: &str| {
            answer["permissions"][name]
                .as_bool()
                .with_context(|| format!("GitHub didn't say whether it has the {name} role"))
        };
        Ok(Role {
            id: id.context("GitHub's answer has no repository id")?,
            repo: repo
                .context("GitHub's answer has no repository name")?
                .to_owned(),
            allowed: role("admin")? | role("maintain")?,
        })
    };
    read().with_context(checking)
}

/// [`release_role`] of the account `profile` uses for `repo`.
pub async fn role_for(profile: &Profile, repo: &Repo) -> Result<Role> {
    release_role(&repo_api(profile, repo).await?, &repo.slug).await
}

/// GitHub as the account `profile` uses for `repo`.
pub(crate) async fn repo_api(profile: &Profile, repo: &Repo) -> Result<GhApi> {
    let repo = RepoRef {
        host: repo.host.clone(),
        slug: repo.slug.clone(),
    };
    account_api(profile, &repo).await
}

/// GitHub as the account `profile` uses for `repo`: the one connected to it, else the
/// profile's own sign-in, which must be on its host.
pub(crate) async fn account_api(profile: &Profile, repo: &RepoRef) -> Result<GhApi> {
    let creds = github_for(profile, &repo.host, &repo.slug, &Cli::gh()).await?;
    ensure!(
        creds.host.eq_ignore_ascii_case(&repo.host),
        "{} is on {}, but profile '{}' is signed in to {}",
        repo.slug,
        repo.host,
        profile.name,
        creds.host
    );
    Ok(GhApi::new(creds))
}

/// The repository `repo` names (else the tracked one).
pub(crate) fn repository(profile: &Profile, repo: Option<&str>) -> Result<RepoRef> {
    let (host, slug) = match repo {
        // An account connected to the repository needs no sign-in of the profile's own.
        Some(repo) => {
            let host = profile.github_host();
            let host = host.as_deref().unwrap_or(crate::github::default_host());
            crate::github::parse_repo(repo, host)?
        }
        None => crate::release_notes::target(profile, None)?,
    };
    Ok(RepoRef { host, slug })
}

/// The repository, its id, its default branch's head and the tag, if it exists (through an
/// annotated tag to its commit).
const TARGET_QUERY: &str = "query ReleaseTarget($owner: String!, $name: String!, $tag: String!) { repository(owner: $owner, name: $name) { id name nameWithOwner defaultBranchRef { name target { oid } } ref(qualifiedName: $tag) { target { oid ... on Tag { target { oid } } } } } }";

/// The UX check's workflow: a commit that has it is released only once its latest run on the
/// commit passed, as its CI and the Windows tests must have (#1753).
pub const UX_WORKFLOW: &str = ".github/workflows/ux.yml";

/// A commit, its combined check status and its [`UX_WORKFLOW`] (`$ux` is `<rev>:<path>`),
/// null when it has none.
const COMMIT_QUERY: &str = "query ReleaseCommit($owner: String!, $name: String!, $rev: String!, $ux: String!) { repository(owner: $owner, name: $name) { object(expression: $rev) { oid ... on Commit { statusCheckRollup { state contexts(first: 100) { nodes { ... on CheckRun { name status conclusion } ... on StatusContext { context state } } } } } } ux: object(expression: $ux) { oid } } }";

/// GitHub's GraphQL and REST APIs (the GitHub CLI; a fake in tests).
#[async_trait]
pub trait GitHub: Api {
    /// REST `endpoint` (`repos/owner/repo/...`) with `method` and a JSON `body`: GitHub's
    /// JSON answer; an HTTP error fails with GitHub's message.
    async fn rest(&self, method: &str, endpoint: &str, body: Option<Value>) -> Result<Value>;
    /// The bytes REST `endpoint` answers with (a release asset's).
    async fn download(&self, endpoint: &str) -> Result<Vec<u8>>;
}

#[async_trait]
impl GitHub for GhApi {
    async fn rest(&self, method: &str, endpoint: &str, body: Option<Value>) -> Result<Value> {
        GhApi::rest(self, method, endpoint, body.as_ref()).await
    }

    async fn download(&self, endpoint: &str) -> Result<Vec<u8>> {
        GhApi::download(self, endpoint, DOWNLOAD_WAIT).await
    }
}

/// What to publish.
#[derive(Debug, Clone)]
pub struct Publish {
    /// The version, which is the tag: `vX.Y.Z`.
    pub version: String,
    /// The release's notes (Markdown).
    pub notes: String,
    /// The commit to tag (its id, or the start of it); default: the default branch's head.
    pub sha: Option<String>,
    /// How long the workflows the tag starts may take.
    pub wait: Duration,
    /// How often they are read while waiting.
    pub poll: Duration,
}

/// A published release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Published {
    /// `owner/repo`.
    pub repo: String,
    pub tag: String,
    /// The tagged commit.
    pub commit: String,
    /// `<Repository name> vX.Y.Z`.
    pub title: String,
    /// The release's page.
    pub url: String,
    /// The assets checked against `SHA256SUMS`; none when the release has no `SHA256SUMS`.
    pub checked: Option<usize>,
}

/// [`publish`] in `repo` (else the tracked repository) with the account the profile uses for
/// it. A model's shell or check may not publish a protected one, whatever its owner allowed.
pub async fn for_profile(
    profile: &Profile,
    repo: Option<&str>,
    request: &Publish,
    progress: &mut (dyn FnMut(String) + Send),
) -> Result<Published> {
    let repo = repository(profile, repo)?;
    let gate = Gate::find(profile, &repo.host, &repo.slug)?;
    if gate.protects(&repo.slug) {
        owners_own("publish a release of a protected repository")?;
    }
    let api = account_api(profile, &repo).await?;
    publish(&api, &gate, &repo.slug, request, progress).await
}

/// Tags the commit `request` names in `slug`, waits for the workflows the tag starts,
/// checks the release's assets against its `SHA256SUMS` and publishes it as the latest
/// release, saying what it does through `progress`. `gate` is asked before each write.
pub(crate) async fn publish(
    api: &dyn GitHub,
    gate: &Gate<'_>,
    slug: &str,
    request: &Publish,
    progress: &mut (dyn FnMut(String) + Send),
) -> Result<Published> {
    let prepared = prepare(api, gate, slug, request, None).await?;
    prepared.push(api, gate).await?;
    let Prepared {
        repo,
        branch,
        tag,
        commit,
        title,
        ..
    } = prepared;
    progress(format!(
        "tagged commit {} of {branch} as {tag}",
        short(&commit)
    ));

    let tagged = Tagged {
        api,
        gate,
        repo: &repo,
        tag: &tag,
        commit: &commit,
    };
    let (url, checked) = tagged
        .release(request, &title, progress)
        .await
        .with_context(|| {
            format!(
                "tag {tag} is on commit {} of {repo}, but its release isn't published",
                short(&commit)
            )
        })?;
    Ok(Published {
        repo,
        tag,
        commit,
        title,
        url,
        checked,
    })
}

/// The object alone starts no workflows. Save its identity before creating the ref.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct Prepared {
    pub repo: String,
    pub branch: String,
    pub tag: String,
    pub commit: String,
    pub title: String,
    object: String,
}

async fn target(api: &dyn GitHub, gate: &Gate<'_>, slug: &str, tag: &str) -> Result<Value> {
    gate.check(slug)?;
    let (owner, name) = slug.split_once('/').context("expected owner/repo")?;
    let reply = api
        .graphql(
            TARGET_QUERY,
            json!({ "owner": owner, "name": name, "tag": format!("refs/tags/{tag}") }),
        )
        .await?;
    if reply.data["repository"].is_null() || !reply.errors.is_empty() {
        return Err(failure(&reply, || {
            format!("GitHub has no repository {slug}")
        }));
    }
    gate.check_node(slug, reply.data["repository"]["id"].as_str())?;
    Ok(reply.data["repository"].clone())
}

pub(crate) async fn prepare(
    api: &dyn GitHub,
    gate: &Gate<'_>,
    slug: &str,
    request: &Publish,
    expected_branch: Option<&str>,
) -> Result<Prepared> {
    let tag = version(&request.version)?;
    if request.notes.trim().is_empty() {
        bail!("the notes are empty: write the release's notes in the file --notes names");
    }
    let sha = request.sha.as_deref().map(commit_id).transpose()?;
    let (owner, name) = slug
        .split_once('/')
        .with_context(|| format!("{slug:?} isn't owner/repo"))?;
    let repository = target(api, gate, slug, &tag).await?;
    let repo = repository["nameWithOwner"]
        .as_str()
        .context("missing release repository name")?
        .to_owned();
    gate.check(&repo)?;
    let branch = repository["defaultBranchRef"]["name"]
        .as_str()
        .with_context(|| format!("{repo} has no default branch"))?
        .to_owned();
    let title = format!(
        "{} {tag}",
        capitalized(repository["name"].as_str().unwrap_or(name))
    );
    if let Some(expected) = expected_branch {
        ensure!(
            repo.eq_ignore_ascii_case(slug)
                && branch == expected
                && repository.get("ref").is_some(),
            "could not confirm the tag and default branch of {slug}"
        );
    }
    if !repository["ref"].is_null() {
        let target = &repository["ref"]["target"];
        let tagged = target["target"]["oid"]
            .as_str()
            .or(target["oid"].as_str())
            .unwrap_or_default();
        bail!(
            "{repo} already has tag {tag} (on commit {}). Nothing was tagged: choose another \
             version",
            short(tagged)
        );
    }
    let rev = match &sha {
        Some(sha) => sha.clone(),
        None => repository["defaultBranchRef"]["target"]["oid"]
            .as_str()
            .with_context(|| format!("GitHub didn't say which commit {branch} is at"))?
            .to_owned(),
    };

    let reply = api
        .graphql(
            COMMIT_QUERY,
            json!({
                "owner": owner,
                "name": name,
                "rev": rev,
                "ux": format!("{rev}:{UX_WORKFLOW}"),
            }),
        )
        .await?;
    if !reply.errors.is_empty() {
        return Err(failure(&reply, || format!("cannot check {rev}")));
    }
    let has_ux = !reply.data["repository"]["ux"].is_null();
    let object = &reply.data["repository"]["object"];
    let Some(commit) = object["oid"].as_str().map(str::to_owned) else {
        return Err(failure(&reply, || format!("{repo} has no commit {rev}")));
    };
    let Some(rollup) = object.get("statusCheckRollup") else {
        bail!("{rev} isn't a commit of {repo}");
    };
    if expected_branch.is_some() {
        ensure!(commit == rev, "expected merge commit {rev}, got {commit}");
    }
    if sha.is_some() {
        let compared = api
            .rest(
                "GET",
                &format!("repos/{repo}/compare/{commit}...{branch}"),
                None,
            )
            .await?;
        let status = compared["status"].as_str().unwrap_or("unknown");
        if !matches!(status, "ahead" | "identical") {
            bail!(
                "commit {} isn't on {branch}, {repo}'s default branch ({status}). Nothing was \
                 tagged",
                short(&commit)
            );
        }
    }
    ci_green(rollup, &branch, &commit)?;
    if has_ux {
        ux_passed(api, &repo, &branch, &commit).await?;
    }

    gate.confirm(api, &repo).await?;
    let made = api
        .rest(
            "POST",
            &format!("repos/{repo}/git/tags"),
            Some(json!({ "tag": tag, "message": title, "object": commit, "type": "commit" })),
        )
        .await
        .with_context(|| format!("making tag {tag}. Nothing was tagged"))?;
    let object = made["sha"]
        .as_str()
        .with_context(|| format!("GitHub didn't say which tag object {tag} is"))?;
    Ok(Prepared {
        repo,
        branch,
        tag,
        commit,
        title,
        object: object.to_owned(),
    })
}

impl Prepared {
    pub(crate) async fn push(&self, api: &dyn GitHub, gate: &Gate<'_>) -> Result<()> {
        gate.confirm(api, &self.repo).await?;
        api.rest(
            "POST",
            &format!("repos/{}/git/refs", self.repo),
            Some(json!({ "ref": format!("refs/tags/{}", self.tag), "sha": self.object })),
        )
        .await
        .with_context(|| format!("making tag {}", self.tag))?;
        Ok(())
    }

    /// Whether GitHub shows the repository without any such tag.
    pub(crate) async fn absent(&self, api: &dyn GitHub, gate: &Gate<'_>) -> Result<bool> {
        let repository = target(api, gate, &self.repo, &self.tag).await?;
        Ok(repository["nameWithOwner"] == self.repo
            && repository.get("ref").is_some_and(Value::is_null))
    }

    pub(crate) async fn confirmed<'a>(
        &'a self,
        api: &'a dyn GitHub,
        gate: &'a Gate<'a>,
    ) -> Result<Tagged<'a>> {
        let repository = target(api, gate, &self.repo, &self.tag).await?;
        let tag = &repository["ref"]["target"];
        ensure!(
            repository["nameWithOwner"] == self.repo
                && tag["oid"] == self.object
                && tag["target"]["oid"] == self.commit,
            "cannot confirm the saved tag {} on commit {}; check it on GitHub",
            self.tag,
            self.commit
        );
        Ok(self.tagged(api, gate))
    }

    /// The tag as it was saved. Only [`Prepared::confirmed`] asks GitHub for it.
    pub(crate) fn tagged<'a>(&'a self, api: &'a dyn GitHub, gate: &'a Gate<'a>) -> Tagged<'a> {
        Tagged {
            api,
            gate,
            repo: &self.repo,
            tag: &self.tag,
            commit: &self.commit,
        }
    }
}

const RELEASES_A_PAGE: usize = 30;
const MOST_RELEASE_PAGES: usize = 100;

/// A tag just made.
pub(crate) struct Tagged<'a> {
    api: &'a dyn GitHub,
    gate: &'a Gate<'a>,
    repo: &'a str,
    tag: &'a str,
    commit: &'a str,
}

impl Tagged<'_> {
    /// Waits for the tag's workflows, checks the release they made and publishes it: the
    /// release's page and the assets checked.
    async fn release(
        &self,
        request: &Publish,
        title: &str,
        progress: &mut (dyn FnMut(String) + Send),
    ) -> Result<(String, Option<usize>)> {
        let (api, repo, tag) = (self.api, self.repo, self.tag);
        self.wait_for_workflows(request, progress).await?;
        let (id, release) = self.find_release().await?;
        let checked = self
            .check_assets(&release, progress)
            .await?
            .map(|(count, _)| count);
        let url = self.set_notes(id, title, &request.notes).await?;
        let latest = api
            .rest("GET", &format!("repos/{repo}/releases/latest"), None)
            .await?;
        if latest["tag_name"].as_str() != Some(tag) {
            bail!("GitHub didn't make {tag} {repo}'s latest release: {url}");
        }
        progress(format!("published {title} as the latest release: {url}"));
        Ok((url, checked))
    }

    pub(crate) async fn find_release(&self) -> Result<(u64, Value)> {
        let (repo, tag) = (self.repo, self.tag);
        self.release_if_any()
            .await?
            .with_context(|| format!("its workflows passed, but {repo} has no release {tag}"))
    }

    /// The tag's release, published or a draft: none when GitHub has none.
    pub(crate) async fn release_if_any(&self) -> Result<Option<(u64, Value)>> {
        let (api, repo, tag) = (self.api, self.repo, self.tag);
        // GitHub finds no draft by its tag, so this reads the list until its end.
        for page in 1..=MOST_RELEASE_PAGES {
            let mut path = format!("repos/{repo}/releases?per_page={RELEASES_A_PAGE}");
            if page > 1 {
                path.push_str(&format!("&page={page}"));
            }
            let releases = api.rest("GET", &path, None).await?;
            let releases = releases
                .as_array()
                .with_context(|| format!("GitHub didn't list the releases of {repo}"))?;
            let release = releases
                .iter()
                .find(|r| r["tag_name"].as_str() == Some(tag));
            if let Some(release) = release {
                let id = release["id"]
                    .as_u64()
                    .with_context(|| format!("GitHub didn't identify release {tag}"))?;
                return Ok(Some((id, release.clone())));
            }
            if releases.len() < RELEASES_A_PAGE {
                return Ok(None);
            }
        }
        bail!("{repo} has too many releases to say whether {tag} has one")
    }

    /// Takes back that release `id` of the tag was published. Its text stays.
    pub(crate) async fn make_draft(&self, id: u64) -> Result<()> {
        let (api, repo) = (self.api, self.repo);
        self.gate.confirm(api, repo).await?;
        let edit = json!({ "draft": true });
        api.rest("PATCH", &format!("repos/{repo}/releases/{id}"), Some(edit))
            .await?;
        Ok(())
    }

    /// Leaves the tag's `release` a draft whose text starts with `note`, or makes that draft when
    /// there is none. The tag stays as it is.
    pub(crate) async fn leave_unpublished(
        &self,
        release: Option<&(u64, Value)>,
        title: &str,
        note: &str,
    ) -> Result<()> {
        let (api, repo, tag) = (self.api, self.repo, self.tag);
        self.gate.confirm(api, repo).await?;
        match release {
            Some((id, release)) => {
                let said = release["body"].as_str().unwrap_or_default();
                let body = if said.contains(note) {
                    said.to_owned()
                } else {
                    format!("{note}\n\n{said}").trim_end().to_owned()
                };
                let edit = json!({ "body": body, "draft": true });
                api.rest("PATCH", &format!("repos/{repo}/releases/{id}"), Some(edit))
                    .await?;
            }
            None => {
                let draft = json!({
                    "tag_name": tag,
                    "name": title,
                    "body": note,
                    "draft": true,
                    "prerelease": false,
                });
                api.rest("POST", &format!("repos/{repo}/releases"), Some(draft))
                    .await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn set_notes(&self, id: u64, title: &str, notes: &str) -> Result<String> {
        let repo = self.repo;
        self.gate.confirm(self.api, repo).await?;
        let published = self
            .api
            .rest(
                "PATCH",
                &format!("repos/{repo}/releases/{id}"),
                Some(json!({
                    "name": title,
                    "body": notes,
                    "draft": false,
                    "prerelease": false,
                    "make_latest": "true",
                })),
            )
            .await?;
        let url = published["html_url"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        Ok(url)
    }

    /// Waits until the workflows the tag started all finished, at most `request.wait`; fails
    /// when one didn't pass.
    async fn wait_for_workflows(
        &self,
        request: &Publish,
        progress: &mut (dyn FnMut(String) + Send),
    ) -> Result<()> {
        let started = Instant::now();
        let mut said = String::new();
        loop {
            let runs = self.runs().await?;
            let state = self.runs_state(&runs);
            if state != said {
                let minutes = started.elapsed().as_secs() / 60;
                progress(format!("{state} ({minutes} min)"));
                said = state;
            }
            if self.passed(&runs, request.wait, started.elapsed(), None)? {
                return Ok(());
            }
            tokio::time::sleep(request.poll).await;
        }
    }

    /// The runs of the workflows the tag started.
    pub(crate) async fn runs(&self) -> Result<Vec<Value>> {
        let (repo, tag) = (self.repo, self.tag);
        let mut answer = self
            .api
            .rest(
                "GET",
                &format!(
                    "repos/{repo}/actions/runs?event=push&head_sha={}&per_page=100",
                    self.commit
                ),
                None,
            )
            .await?;
        // Runs on the same commit pushed to a branch aren't the tag's.
        let Value::Array(mut runs) = answer["workflow_runs"].take() else {
            return Ok(Vec::new());
        };
        runs.retain(|run| {
            run["head_branch"].as_str() == Some(tag)
                && run["head_sha"]
                    .as_str()
                    .is_none_or(|sha| sha == self.commit)
        });
        Ok(runs)
    }

    fn runs_state(&self, runs: &[Value]) -> String {
        if runs.is_empty() {
            return format!("waiting for the workflows tag {} starts", self.tag);
        }
        let states = runs
            .iter()
            .map(|run| format!("{}: {}", run_name(run), run_state(run)));
        states.collect::<Vec<_>>().join(", ")
    }

    /// Whether the tag's `runs` all passed, one of `required` among them: false while they may
    /// still, for at most `wait`. Fails when one didn't pass.
    pub(crate) fn passed(
        &self,
        runs: &[Value],
        wait: Duration,
        elapsed: Duration,
        required: Option<&str>,
    ) -> Result<bool> {
        let tag = self.tag;
        let limit = wait.as_secs().div_ceil(60);
        let missing = required.filter(|path| {
            !runs.iter().any(|run| {
                run["head_sha"] == self.commit
                    && run["path"].as_str().and_then(|s| s.split('@').next()) == Some(*path)
            })
        });
        if !runs.is_empty() && runs.iter().all(|run| run["status"] == "completed") {
            let failed: Vec<String> = runs
                .iter()
                .filter(|run| run["conclusion"] != "success")
                .map(|run| {
                    format!(
                        "{} ({}: {})",
                        run_name(run),
                        run_state(run),
                        run["html_url"].as_str().unwrap_or_default()
                    )
                })
                .collect();
            if !failed.is_empty() {
                bail!("the release workflow failed: {}", failed.join(", "));
            }
            if missing.is_none() {
                return Ok(true);
            }
        }
        if elapsed >= wait {
            if let Some(path) = missing {
                bail!(
                    "no run of {path} for tag {tag} on {} within {limit} min",
                    self.commit
                );
            }
            if runs.is_empty() {
                bail!("no workflow started for tag {tag} within {limit} min");
            }
            let urls: Vec<&str> = runs
                .iter()
                .filter_map(|run| run["html_url"].as_str())
                .collect();
            bail!(
                "the release workflow didn't finish within {limit} min: {}",
                urls.join(", ")
            );
        }
        Ok(false)
    }

    /// Checks every asset of `release` against its `SHA256SUMS`, when it has one: the number
    /// of assets checked and the digest of the manifest the checks used.
    pub(crate) async fn check_assets(
        &self,
        release: &Value,
        progress: &mut (dyn FnMut(String) + Send),
    ) -> Result<Option<(usize, String)>> {
        let repo = self.repo;
        let assets: Vec<(&str, u64)> = release["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| Some((a["name"].as_str()?, a["id"].as_u64()?)))
            .collect();
        let Some(&(_, sums_id)) = assets.iter().find(|(name, _)| *name == SUMS) else {
            progress(format!(
                "release {} has no {SUMS}: its assets weren't checked",
                self.tag
            ));
            return Ok(None);
        };
        let sums = self
            .api
            .download(&format!("repos/{repo}/releases/assets/{sums_id}"))
            .await
            .with_context(|| format!("downloading {SUMS}"))?;
        let digest = sha256_hex(&sums);
        let sums = parse_sums(&sums)?;
        let mut problems = Vec::new();
        let mut checked = 0;
        for &(name, id) in assets.iter().filter(|(name, _)| *name != SUMS) {
            let Some(expected) = sums.get(name) else {
                problems.push(format!("{name} isn't in {SUMS}"));
                continue;
            };
            let bytes = self
                .api
                .download(&format!("repos/{repo}/releases/assets/{id}"))
                .await
                .with_context(|| format!("downloading {name}"))?;
            if sha256_hex(&bytes) == *expected {
                checked += 1;
                progress(format!("{name} matches {SUMS}"));
            } else {
                problems.push(format!("{name}'s checksum isn't the one in {SUMS}"));
            }
        }
        for name in sums.keys() {
            if !assets.iter().any(|(asset, _)| *asset == name.as_str()) {
                problems.push(format!("{SUMS} lists {name}, which the release lacks"));
            }
        }
        if !problems.is_empty() {
            bail!(
                "the release's assets don't match its {SUMS}: {}. The release was left as \
                 its workflow made it",
                problems.join("; ")
            );
        }
        progress(format!("checked {checked} assets against {SUMS}"));
        Ok(Some((checked, digest)))
    }
}

/// `SHA256SUMS`' lines (`<sha256>  <file>`, or `<sha256> *<file>`): each file's checksum.
fn parse_sums(sums: &[u8]) -> Result<BTreeMap<String, String>> {
    let sums = std::str::from_utf8(sums).with_context(|| format!("{SUMS} isn't text"))?;
    let mut files = BTreeMap::new();
    for (n, line) in sums.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let parsed = line.split_once(' ').and_then(|(hash, file)| {
            let file = file.trim_start_matches([' ', '*']);
            let file = file.strip_prefix("./").unwrap_or(file);
            (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !file.is_empty())
                .then(|| (file.to_owned(), hash.to_ascii_lowercase()))
        });
        let Some((file, hash)) = parsed else {
            bail!("line {} of {SUMS} isn't `<sha256>  <file>`", n + 1);
        };
        files.insert(file, hash);
    }
    Ok(files)
}

/// Fails, saying why, unless the commit's combined check status is a success.
fn ci_green(rollup: &Value, branch: &str, commit: &str) -> Result<()> {
    let why = match rollup["state"].as_str() {
        Some("SUCCESS") => return Ok(()),
        None => "no checks ran on it".to_owned(),
        Some(state) => {
            let said = match state {
                "PENDING" | "EXPECTED" => "its checks haven't finished".to_owned(),
                "FAILURE" | "ERROR" => "its checks failed".to_owned(),
                other => format!("its checks are {}", other.to_lowercase()),
            };
            let checks: Vec<String> = rollup["contexts"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(not_green)
                .collect();
            if checks.is_empty() {
                said
            } else {
                format!("{said} ({})", checks.join(", "))
            }
        }
    };
    bail!(
        "{branch}'s CI isn't green on commit {}: {why}. Nothing was tagged",
        short(commit)
    )
}

/// Fails, saying why, unless the latest run of [`UX_WORKFLOW`] on `commit` of `repo` passed:
/// a commit with no run of it isn't released, as one whose run failed or hasn't finished.
async fn ux_passed(api: &dyn GitHub, repo: &str, branch: &str, commit: &str) -> Result<()> {
    let answer = api
        .rest(
            "GET",
            &format!("repos/{repo}/actions/runs?head_sha={commit}&per_page=100"),
            None,
        )
        .await?;
    // GitHub lists the newest run first; a run's path is `<file>@<ref>` when it names one.
    let latest = answer["workflow_runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|run| {
            let path = run["path"].as_str().unwrap_or_default();
            path.split('@').next() == Some(UX_WORKFLOW)
        })
        .reduce(|newest, run| {
            if run["run_number"].as_u64() > newest["run_number"].as_u64() {
                run
            } else {
                newest
            }
        });
    let Some(run) = latest else {
        bail!(
            "ux has no run on commit {} of {branch}: a release waits for the UX check \
             ({UX_WORKFLOW}) to pass on its commit. Nothing was tagged",
            short(commit)
        );
    };
    let finished = run["status"] == "completed";
    if finished && run["conclusion"] == "success" {
        return Ok(());
    }
    bail!(
        "{} {} on commit {} of {branch} ({}: {}). Nothing was tagged",
        run_name(run),
        if finished {
            "didn't pass"
        } else {
            "hasn't finished"
        },
        short(commit),
        run_state(run),
        run["html_url"].as_str().unwrap_or_default()
    )
}

/// `name: state` for a check that didn't pass.
fn not_green(check: &Value) -> Option<String> {
    let (name, state) = match check["status"].as_str() {
        Some("COMPLETED") => (check["name"].as_str()?, check["conclusion"].as_str()?),
        Some(status) => (check["name"].as_str()?, status),
        None => (check["context"].as_str()?, check["state"].as_str()?),
    };
    if matches!(state, "SUCCESS" | "NEUTRAL" | "SKIPPED") {
        return None;
    }
    Some(format!(
        "{name}: {}",
        state.to_lowercase().replace('_', " ")
    ))
}

fn run_name(run: &Value) -> &str {
    run["name"].as_str().unwrap_or("a workflow")
}

/// A workflow run's conclusion once it finished, else its status.
fn run_state(run: &Value) -> String {
    let state = if run["status"] == "completed" {
        run["conclusion"].as_str().unwrap_or("completed")
    } else {
        run["status"].as_str().unwrap_or("queued")
    };
    state.replace('_', " ")
}

/// `version` if it is `vX.Y.Z`.
pub(crate) fn version(version: &str) -> Result<String> {
    let numbers: Vec<&str> = version
        .strip_prefix('v')
        .map(|rest| rest.split('.').collect())
        .unwrap_or_default();
    if numbers.len() != 3
        || numbers
            .iter()
            .any(|n| n.is_empty() || n.len() > 9 || !n.bytes().all(|b| b.is_ascii_digit()))
    {
        bail!("{version:?} isn't a version like v1.2.3");
    }
    Ok(version.to_owned())
}

/// `sha` if it is a commit id or the start of one.
pub(crate) fn commit_id(sha: &str) -> Result<String> {
    let sha = sha.trim();
    if !(7..=64).contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{sha:?} isn't a commit id");
    }
    Ok(sha.to_ascii_lowercase())
}

/// A repository's name as a release title starts: `proofkin` is `Proofkin`.
fn capitalized(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub(crate) fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::anyhow;

    use super::*;
    use crate::tracker::Reply;

    const HEAD: &str = "1234567890abcdef1234567890abcdef12345678";
    const OTHER: &str = "abcdef0123456789abcdef0123456789abcdef01";

    type Answer = Box<dyn Fn(&str, &Value) -> Value + Send + Sync>;

    /// [`super::publish`] for a profile without linked repositories or permissions.
    async fn publish(
        api: &dyn GitHub,
        slug: &str,
        request: &Publish,
        progress: &mut (dyn FnMut(String) + Send),
    ) -> Result<Published> {
        let home = tempfile::tempdir()?;
        let profile = Profile::open_in(home.path(), "boss")?;
        let gate = Gate::find(&profile, "github.com", slug)?;
        super::publish(api, &gate, slug, request, progress).await
    }

    /// GitHub answering GraphQL queries with `graphql(query, variables)` and REST calls with
    /// `rest("METHOD endpoint", body)`, with `files` to download; keeping the REST calls made.
    struct Fake {
        graphql: Answer,
        rest: Answer,
        files: HashMap<String, Vec<u8>>,
        calls: Mutex<Vec<(String, Value)>>,
        account: Option<crate::github::GithubCredentials>,
    }

    impl Fake {
        fn new(
            graphql: impl Fn(&str, &Value) -> Value + Send + Sync + 'static,
            rest: impl Fn(&str, &Value) -> Value + Send + Sync + 'static,
        ) -> Self {
            Self {
                graphql: Box::new(graphql),
                rest: Box::new(rest),
                files: HashMap::new(),
                calls: Mutex::new(Vec::new()),
                account: None,
            }
        }

        fn with_file(mut self, id: u64, bytes: &[u8]) -> Self {
            self.files.insert(
                format!("repos/acme/shop/releases/assets/{id}"),
                bytes.to_vec(),
            );
            self
        }

        fn calls(&self) -> Vec<String> {
            let calls = self.calls.lock().unwrap();
            calls.iter().map(|(call, _)| call.clone()).collect()
        }

        fn called(&self, call: &str) -> bool {
            self.calls().iter().any(|c| c == call)
        }

        fn body(&self, call: &str) -> Value {
            let calls = self.calls.lock().unwrap();
            let found = calls.iter().find(|(c, _)| c == call);
            found.map(|(_, body)| body.clone()).expect(call)
        }
    }

    #[async_trait]
    impl Api for Fake {
        async fn graphql(&self, query: &str, variables: Value) -> Result<Reply> {
            Ok(Reply::from_value((self.graphql)(query, &variables)))
        }

        fn account(&self) -> Option<&crate::github::GithubCredentials> {
            self.account.as_ref()
        }
    }

    #[async_trait]
    impl GitHub for Fake {
        async fn rest(&self, method: &str, endpoint: &str, body: Option<Value>) -> Result<Value> {
            let call = format!("{method} {endpoint}");
            let body = body.unwrap_or(Value::Null);
            let answer = (self.rest)(&call, &body);
            self.calls.lock().unwrap().push((call, body));
            Ok(answer)
        }

        async fn download(&self, endpoint: &str) -> Result<Vec<u8>> {
            let mut calls = self.calls.lock().unwrap();
            calls.push((format!("DOWNLOAD {endpoint}"), Value::Null));
            self.files
                .get(endpoint)
                .cloned()
                .ok_or_else(|| anyhow!("no {endpoint}"))
        }
    }

    /// GitHub's answer for acme/shop, at HEAD, with tag `tag` (null when it doesn't exist).
    fn target(tag: Value) -> Value {
        json!({ "data": { "repository": {
            "id": "R_shop",
            "name": "shop",
            "nameWithOwner": "acme/shop",
            "defaultBranchRef": { "name": "main", "target": { "oid": HEAD } },
            "ref": tag,
        } } })
    }

    fn commit(oid: &str, rollup: Value) -> Value {
        json!({ "data": { "repository": { "object": { "oid": oid, "statusCheckRollup": rollup } } } })
    }

    fn green() -> Value {
        json!({ "state": "SUCCESS", "contexts": { "nodes": [
            { "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS" },
        ] } })
    }

    /// GraphQL for an untagged HEAD with CI `rollup`.
    fn untagged(rollup: Value) -> impl Fn(&str, &Value) -> Value + Send + Sync + 'static {
        move |query, vars| {
            if query.starts_with("query ReleaseTarget(") {
                assert_eq!(vars["tag"], "refs/tags/v1.3.0");
                target(Value::Null)
            } else {
                let rev = vars["rev"].as_str().unwrap();
                commit(if rev == HEAD { HEAD } else { OTHER }, rollup.clone())
            }
        }
    }

    fn run(name: &str, branch: &str, status: &str, conclusion: Option<&str>) -> Value {
        json!({
            "name": name,
            "head_branch": branch,
            "status": status,
            "conclusion": conclusion,
            "html_url": format!("https://github.com/acme/shop/actions/runs/{name}"),
        })
    }

    /// The tag's release workflow, finished with `conclusion` on the first poll.
    fn finished(conclusion: &str) -> Vec<Value> {
        let done = run("release", "v1.3.0", "completed", Some(conclusion));
        vec![json!([done])]
    }

    fn release(assets: &[(u64, &str)]) -> Value {
        let assets: Vec<Value> = assets
            .iter()
            .map(|(id, name)| json!({ "id": id, "name": name }))
            .collect();
        json!([
            { "id": 6, "tag_name": "v1.2.0", "assets": [] },
            { "id": 7, "tag_name": "v1.3.0", "draft": true, "assets": assets },
        ])
    }

    fn request(sha: Option<&str>, wait: Duration) -> Publish {
        Publish {
            version: "v1.3.0".into(),
            notes: "Shop 1.3 exports orders.".into(),
            sha: sha.map(str::to_owned),
            wait,
            poll: Duration::ZERO,
        }
    }

    fn runs_call() -> String {
        format!("GET repos/acme/shop/actions/runs?event=push&head_sha={HEAD}&per_page=100")
    }

    /// REST answers for a tag whose workflow answers `runs` on each poll in turn (the last
    /// one from then on), then a release with `assets`.
    fn rest_after_tagging(
        runs: Vec<Value>,
        assets: &'static [(u64, &'static str)],
    ) -> impl Fn(&str, &Value) -> Value + Send + Sync + 'static {
        let polls = AtomicUsize::new(0);
        let runs_call = runs_call();
        move |call, _| match call {
            "POST repos/acme/shop/git/tags" => json!({ "sha": "tagobject" }),
            "POST repos/acme/shop/git/refs" => json!({ "ref": "refs/tags/v1.3.0" }),
            "GET repos/acme/shop/releases?per_page=30" => release(assets),
            "PATCH repos/acme/shop/releases/7" => {
                json!({ "html_url": "https://github.com/acme/shop/releases/tag/v1.3.0" })
            }
            "GET repos/acme/shop/releases/latest" => json!({ "tag_name": "v1.3.0" }),
            call if call == runs_call => {
                let poll = polls.fetch_add(1, Ordering::SeqCst);
                let answer = runs[poll.min(runs.len() - 1)].clone();
                json!({ "workflow_runs": answer })
            }
            other => panic!("unexpected {other}"),
        }
    }

    const ASSETS: &[(u64, &str)] = &[
        (1, "SHA256SUMS"),
        (2, "shop-linux.tar.gz"),
        (3, "install.sh"),
    ];

    /// GraphQL for an untagged HEAD with CI `rollup`, which has the UX check's workflow.
    fn untagged_with_ux(rollup: Value) -> impl Fn(&str, &Value) -> Value + Send + Sync + 'static {
        let without = untagged(rollup);
        move |query, vars| {
            let mut answer = without(query, vars);
            if query.starts_with("query ReleaseCommit(") {
                assert_eq!(vars["ux"], format!("{HEAD}:.github/workflows/ux.yml"));
                answer["data"]["repository"]["ux"] = json!({ "oid": "uxblob" });
            }
            answer
        }
    }

    /// Every workflow run on HEAD, which the UX check's gate reads.
    fn ux_runs_call() -> String {
        format!("GET repos/acme/shop/actions/runs?head_sha={HEAD}&per_page=100")
    }

    /// Run `number` of workflow `file` on HEAD, pushed to main.
    fn workflow_run(file: &str, number: u64, status: &str, conclusion: Option<&str>) -> Value {
        let name = file.trim_end_matches(".yml");
        json!({
            "name": name,
            "path": format!(".github/workflows/{file}"),
            "run_number": number,
            "event": "push",
            "head_branch": "main",
            "head_sha": HEAD,
            "status": status,
            "conclusion": conclusion,
            "html_url": format!("https://github.com/acme/shop/actions/runs/{name}-{number}"),
        })
    }

    /// `rest`, answering the UX check's gate with `runs` on HEAD.
    fn with_ux_runs(
        runs: Value,
        rest: impl Fn(&str, &Value) -> Value + Send + Sync + 'static,
    ) -> impl Fn(&str, &Value) -> Value + Send + Sync + 'static {
        let ux_call = ux_runs_call();
        move |call, body| {
            if call == ux_call {
                json!({ "workflow_runs": runs.clone() })
            } else {
                rest(call, body)
            }
        }
    }

    /// CI, the Windows tests and ux, all passed.
    fn all_green() -> Value {
        json!({ "state": "SUCCESS", "contexts": { "nodes": [
            { "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS" },
            { "name": "test-windows", "status": "COMPLETED", "conclusion": "SUCCESS" },
            { "name": "ux", "status": "COMPLETED", "conclusion": "SUCCESS" },
        ] } })
    }

    #[tokio::test]
    async fn publish_goes_ahead_once_ci_the_windows_tests_and_ux_all_passed_on_the_commit() {
        let runs = json!([
            workflow_run("ux.yml", 9, "completed", Some("success")),
            workflow_run("windows.yml", 4, "completed", Some("success")),
            workflow_run("ci.yml", 12, "completed", Some("success")),
        ]);
        let github = Fake::new(
            untagged_with_ux(all_green()),
            with_ux_runs(
                runs,
                rest_after_tagging(finished("success"), &[(2, "shop-linux.tar.gz")]),
            ),
        );

        let published = publish(
            &github,
            "acme/shop",
            &request(None, Duration::from_secs(3600)),
            &mut |_| {},
        )
        .await
        .unwrap();

        assert_eq!(published.commit, HEAD);
        let calls = github.calls();
        assert_eq!(
            calls[..2],
            [ux_runs_call(), "POST repos/acme/shop/git/tags".to_owned()],
            "ux is read before anything is tagged"
        );
        assert!(github.called("PATCH repos/acme/shop/releases/7"));
    }

    #[tokio::test]
    async fn publish_holds_a_commit_whose_ux_run_is_missing_or_failed_and_tags_nothing() {
        async fn held(github: Fake) -> String {
            let request = request(None, Duration::from_secs(60));
            let err = publish(&github, "acme/shop", &request, &mut |_| {})
                .await
                .unwrap_err();
            assert!(
                !github.calls().iter().any(|c| c.starts_with("POST")),
                "tagged: {:?}",
                github.calls()
            );
            format!("{err:#}")
        }
        let never = |call: &str, _: &Value| -> Value { panic!("unexpected {call}") };
        let others = || {
            vec![
                workflow_run("ci.yml", 12, "completed", Some("success")),
                workflow_run("windows.yml", 4, "completed", Some("success")),
            ]
        };

        // CI and the Windows tests passed, but ux never ran on the commit.
        let green = json!({ "state": "SUCCESS", "contexts": { "nodes": [
            { "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS" },
            { "name": "test-windows", "status": "COMPLETED", "conclusion": "SUCCESS" },
        ] } });
        let missing = Fake::new(
            untagged_with_ux(green.clone()),
            with_ux_runs(json!(others()), never),
        );
        assert_eq!(
            held(missing).await,
            "ux has no run on commit 1234567 of main: a release waits for the UX check \
             (.github/workflows/ux.yml) to pass on its commit. Nothing was tagged"
        );
        let none = Fake::new(untagged_with_ux(green), with_ux_runs(json!([]), never));
        assert!(
            held(none)
                .await
                .starts_with("ux has no run on commit 1234567 of main")
        );

        // A failed ux check run holds it as a failed Windows one does.
        let failed = json!({ "state": "FAILURE", "contexts": { "nodes": [
            { "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS" },
            { "name": "test-windows", "status": "COMPLETED", "conclusion": "SUCCESS" },
            { "name": "ux", "status": "COMPLETED", "conclusion": "FAILURE" },
        ] } });
        assert_eq!(
            held(Fake::new(untagged_with_ux(failed), never)).await,
            "main's CI isn't green on commit 1234567: its checks failed (ux: failure). Nothing \
             was tagged"
        );

        // ux's latest run on the commit counts: a failed or unfinished one holds it.
        let mut rerun_failed = others();
        rerun_failed.push(workflow_run("ux.yml", 7, "completed", Some("success")));
        rerun_failed.push(workflow_run("ux.yml", 8, "completed", Some("failure")));
        assert_eq!(
            held(Fake::new(
                untagged_with_ux(all_green()),
                with_ux_runs(json!(rerun_failed), never),
            ))
            .await,
            "ux didn't pass on commit 1234567 of main (failure: \
             https://github.com/acme/shop/actions/runs/ux-8). Nothing was tagged"
        );
        let mut running = others();
        running.push(workflow_run("ux.yml", 8, "in_progress", None));
        assert_eq!(
            held(Fake::new(
                untagged_with_ux(all_green()),
                with_ux_runs(json!(running), never),
            ))
            .await,
            "ux hasn't finished on commit 1234567 of main (in progress: \
             https://github.com/acme/shop/actions/runs/ux-8). Nothing was tagged"
        );
    }

    #[tokio::test]
    async fn publish_tags_the_head_waits_for_the_release_workflow_checks_assets_and_publishes() {
        let sums = format!(
            "{}  shop-linux.tar.gz\n{} *install.sh\n",
            sha256_hex(b"linux build"),
            sha256_hex(b"#!/bin/sh").to_uppercase()
        );
        let github = Fake::new(
            untagged(green()),
            rest_after_tagging(
                vec![
                    json!([]),
                    json!([
                        run("release", "v1.3.0", "in_progress", None),
                        // The same commit's push to main: not the tag's.
                        run("ci", "main", "completed", Some("failure")),
                    ]),
                    json!([run("release", "v1.3.0", "completed", Some("success"))]),
                ],
                ASSETS,
            ),
        )
        .with_file(1, sums.as_bytes())
        .with_file(2, b"linux build")
        .with_file(3, b"#!/bin/sh");
        let mut said = Vec::new();

        let published = publish(
            &github,
            "acme/shop",
            &request(None, Duration::from_secs(3600)),
            &mut |line| said.push(line),
        )
        .await
        .unwrap();

        assert_eq!(
            published,
            Published {
                repo: "acme/shop".into(),
                tag: "v1.3.0".into(),
                commit: HEAD.into(),
                title: "Shop v1.3.0".into(),
                url: "https://github.com/acme/shop/releases/tag/v1.3.0".into(),
                checked: Some(2),
            }
        );
        let runs = runs_call();
        assert_eq!(
            github.calls(),
            [
                "POST repos/acme/shop/git/tags",
                "POST repos/acme/shop/git/refs",
                runs.as_str(),
                runs.as_str(),
                runs.as_str(),
                "GET repos/acme/shop/releases?per_page=30",
                "DOWNLOAD repos/acme/shop/releases/assets/1",
                "DOWNLOAD repos/acme/shop/releases/assets/2",
                "DOWNLOAD repos/acme/shop/releases/assets/3",
                "PATCH repos/acme/shop/releases/7",
                "GET repos/acme/shop/releases/latest",
            ]
        );
        assert_eq!(
            github.body("POST repos/acme/shop/git/tags"),
            json!({ "tag": "v1.3.0", "message": "Shop v1.3.0", "object": HEAD, "type": "commit" })
        );
        assert_eq!(
            github.body("POST repos/acme/shop/git/refs"),
            json!({ "ref": "refs/tags/v1.3.0", "sha": "tagobject" })
        );
        assert_eq!(
            github.body("PATCH repos/acme/shop/releases/7"),
            json!({
                "name": "Shop v1.3.0",
                "body": "Shop 1.3 exports orders.",
                "draft": false,
                "prerelease": false,
                "make_latest": "true",
            })
        );
        assert_eq!(
            said,
            [
                "tagged commit 1234567 of main as v1.3.0",
                "waiting for the workflows tag v1.3.0 starts (0 min)",
                "release: in progress (0 min)",
                "release: success (0 min)",
                "shop-linux.tar.gz matches SHA256SUMS",
                "install.sh matches SHA256SUMS",
                "checked 2 assets against SHA256SUMS",
                "published Shop v1.3.0 as the latest release: https://github.com/acme/shop/releases/tag/v1.3.0",
            ]
        );
    }

    #[tokio::test]
    async fn a_tags_release_is_looked_for_on_every_page_before_it_counts_as_absent() {
        const FIRST: &str = "GET repos/acme/shop/releases?per_page=30";
        const SECOND: &str = "GET repos/acme/shop/releases?per_page=30&page=2";
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let gate = Gate::find(&profile, "github.com", "acme/shop").unwrap();
        for (tag, id) in [("v1.3.0", Some(7)), ("v1.4.0", None)] {
            let github = Fake::new(
                |query, _| panic!("unexpected {query}"),
                |call, _| match call {
                    FIRST => (100..130)
                        .map(|id| json!({ "id": id, "tag_name": format!("v2.0.{id}") }))
                        .collect(),
                    SECOND => release(&[]),
                    other => panic!("unexpected {other}"),
                },
            );
            let tagged = Tagged {
                api: &github,
                gate: &gate,
                repo: "acme/shop",
                tag,
                commit: HEAD,
            };
            let found = tagged.release_if_any().await.unwrap();
            assert_eq!(found.map(|(id, _)| id), id);
            assert_eq!(github.calls(), [FIRST, SECOND]);
        }
    }

    #[tokio::test]
    async fn protected_release_targets_are_refused_by_name_and_after_github_resolves_an_alias() {
        let request = request(None, Duration::ZERO);
        // An old name answers with the protected one, a new name only with its id, and an answer
        // without an id could be about either.
        for (slug, field, value, why) in [
            ("McBelton/Proofkin", "id", "", "protected"),
            ("mcbelton/proofkin.git", "id", "", "protected"),
            (
                "acme/shop",
                "nameWithOwner",
                "mcbelton/proofkin",
                "protected",
            ),
            ("acme/shop", "id", PROTECTED_NODE, "protected"),
            (
                "acme/shop",
                "id",
                "",
                "didn't say which repository acme/shop is",
            ),
        ] {
            let github = Fake::new(
                move |query, vars| {
                    assert!(query.starts_with("query ReleaseTarget("));
                    assert_eq!(vars["owner"], "acme");
                    let mut reply = target(Value::Null);
                    reply["data"]["repository"][field] = json!(value);
                    reply
                },
                |call, _| panic!("unexpected {call}"),
            );
            let error = publish(&github, slug, &request, &mut |_| {})
                .await
                .unwrap_err();
            assert!(error.to_string().contains(why), "{error}");
        }
    }

    #[tokio::test]
    async fn a_protected_repository_is_confirmed_again_right_before_each_tag_and_publication() {
        use crate::repo_lessons::{By, release_auto::Change};

        const SLUG: &str = "mcbelton/proofkin";
        const NOT_IT: &str = "not with the repository and name its owner allowed";
        let by = By {
            name: "owner".into(),
            id: "id".into(),
        };
        for (field, value, why) in [
            ("id", json!(8), NOT_IT),
            ("full_name", json!("mcbelton/renamed"), NOT_IT),
            (
                "permissions",
                json!({ "admin": false, "maintain": false }),
                "neither the admin nor the maintain role",
            ),
            ("turned off", Value::Null, "are protected"),
        ] {
            // What changed before the write of that number; nothing did for the last one.
            for changed in 0..=3 {
                let home = tempfile::tempdir().unwrap();
                let profile = Profile::open_in(home.path(), "boss").unwrap();
                let linked = Repo {
                    name: "app".into(),
                    slug: SLUG.into(),
                    host: "github.com".into(),
                    branch: "main".into(),
                    path: home.path().join("app"),
                };
                crate::github::RepoStore {
                    repos: vec![linked.clone()],
                }
                .save(&profile.repos_path())
                .unwrap();
                let allowed = Role {
                    id: 7,
                    repo: SLUG.into(),
                    allowed: true,
                };
                let on = Change {
                    enabled: Some(true),
                    allow_protected: Some(true),
                    ..Default::default()
                };
                on.save_with(Some(&allowed), &profile, &linked, &by, "test")
                    .unwrap();

                let graphql = untagged(green());
                let rest = rest_after_tagging(finished("success"), &[(2, "shop-linux.tar.gz")]);
                let asked = AtomicUsize::new(0);
                let (value, owner, by) = (value.clone(), profile.clone(), by.clone());
                let github = Fake::new(
                    move |query, vars| {
                        let mut answer = graphql(query, vars);
                        if query.starts_with("query ReleaseTarget(") {
                            answer["data"]["repository"]["nameWithOwner"] = json!(SLUG);
                        }
                        answer
                    },
                    move |call, body| {
                        if call != format!("GET repos/{SLUG}") {
                            return rest(&call.replace(SLUG, "acme/shop"), body);
                        }
                        let mut answer = json!({ "id": 7, "full_name": SLUG,
                            "permissions": { "admin": true, "maintain": true } });
                        if asked.fetch_add(1, Ordering::SeqCst) == changed {
                            if value.is_null() {
                                let off = Change {
                                    enabled: Some(false),
                                    ..Default::default()
                                };
                                off.save(&owner, &linked, &by, "test").unwrap();
                            } else {
                                answer[field] = value.clone();
                            }
                        }
                        answer
                    },
                );
                let gate = Gate::find(&profile, "github.com", SLUG).unwrap();
                let request = request(None, Duration::from_secs(3600));
                let published = super::publish(&github, &gate, SLUG, &request, &mut |_| {}).await;
                let writes: Vec<_> = github
                    .calls()
                    .into_iter()
                    .filter(|call| !call.starts_with("GET"))
                    .collect();
                assert_eq!(writes.len(), changed, "{field}: {writes:?}");
                if changed == 3 {
                    published.unwrap();
                    continue;
                }
                // The first write only makes the tag's object, the second one the tag itself:
                // from then on, the error says first that the tag is there.
                let error = format!("{:#}", published.unwrap_err());
                assert!(
                    error.contains("releases of mcbelton/proofkin are protected"),
                    "{error}"
                );
                assert_eq!(
                    error.starts_with("tag v1.3.0 is on"),
                    changed > 1,
                    "{error}"
                );
                assert!(error.contains(why), "{field}: {error}");
            }
        }
    }

    #[tokio::test]
    async fn publishing_uses_the_account_connected_to_the_repository() {
        use crate::profile::GithubAuth;

        let home = tempfile::tempdir().unwrap();
        let mut profile = Profile::open_in(home.path(), "boss").unwrap();
        let shop = repository(&profile, Some("acme/shop")).unwrap();
        assert_eq!(shop.to_string(), "github.com/acme/shop");
        assert!(account_api(&profile, &shop).await.is_err());
        crate::tracker::testing::connect(&profile, shop.clone(), "releaser");
        for own in [
            None,
            Some(("alice", "github.com")),
            Some(("alice", "ghe.example")),
        ] {
            profile.config.github = own.map(|(user, host)| GithubAuth::Gh {
                user: user.into(),
                host: host.into(),
            });
            let api = account_api(&profile, &shop).await.unwrap();
            assert_eq!(api.account().unwrap().user, "releaser");
        }
        let other = repository(&profile, Some("github.com/acme/other")).unwrap();
        let error = account_api(&profile, &other).await.err().unwrap();
        assert!(error.to_string().contains("signed in to ghe.example"));
    }

    /// The id of a repository allowed once stays protected without a permission or its name, that
    /// of the one every boss knows too.
    #[tokio::test]
    async fn a_renamed_protected_repository_stays_protected_after_its_permission_went() {
        use crate::repo_lessons::{By, release_auto::Change};

        for id in [7, PROTECTED_ID] {
            let home = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(home.path(), "boss").unwrap();
            let asked = async |slug: &str, id: u64| {
                let name = slug.to_owned();
                let github = Fake::new(
                    |query, _| panic!("unexpected {query}"),
                    move |_, _| {
                        json!({ "id": id, "full_name": name,
                            "permissions": { "admin": true, "maintain": true } })
                    },
                );
                let gate = Gate::find(&profile, "github.com", slug).unwrap();
                let answer = gate.confirm(&github, slug).await;
                (answer.map_err(|e| e.to_string()), github.calls().len())
            };
            assert_eq!(asked("acme/shop", 8).await, (Ok(()), 0));

            let linked = Repo {
                name: "app".into(),
                slug: "mcbelton/proofkin".into(),
                host: "github.com".into(),
                branch: "main".into(),
                path: home.path().join("app"),
            };
            let by = By {
                name: "owner".into(),
                id: "id".into(),
            };
            let role = Role {
                id,
                repo: linked.slug.clone(),
                allowed: true,
            };
            let on = Change {
                enabled: Some(true),
                allow_protected: Some(true),
                ..Default::default()
            };
            on.save_with(Some(&role), &profile, &linked, &by, "test")
                .unwrap();
            let off = Change {
                enabled: Some(false),
                ..Default::default()
            };
            off.save(&profile, &linked, &by, "test").unwrap();

            let (refused, calls) = asked("acme/renamed", id).await;
            let refused = refused.unwrap_err();
            assert!(refused.contains("acme/renamed are protected"), "{refused}");
            assert_eq!(calls, 1);
            assert_eq!(asked("acme/shop", 8).await, (Ok(()), 1));
        }
    }

    /// GitHub's answer about the role is about the account that asked: a release that began with
    /// one stops once the profile uses another for the repository.
    #[tokio::test]
    async fn a_protected_release_goes_on_only_with_the_account_the_profile_uses_now() {
        use crate::github::{AccountToken, GithubCredentials};
        use crate::repo_lessons::{By, release_auto::Change};

        const SLUG: &str = "mcbelton/proofkin";
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let linked = Repo {
            name: "app".into(),
            slug: SLUG.into(),
            host: "github.com".into(),
            branch: "main".into(),
            path: home.path().join("app"),
        };
        crate::github::RepoStore {
            repos: vec![linked.clone()],
        }
        .save(&profile.repos_path())
        .unwrap();
        let by = By {
            name: "owner".into(),
            id: "id".into(),
        };
        let role = Role {
            id: 7,
            repo: SLUG.into(),
            allowed: true,
        };
        let on = Change {
            enabled: Some(true),
            allow_protected: Some(true),
            ..Default::default()
        };
        on.save_with(Some(&role), &profile, &linked, &by, "test")
            .unwrap();
        let gate = Gate::find(&profile, "github.com", SLUG).unwrap();
        let confirmed = async |user: &str| {
            let mut github = Fake::new(
                |query, _| panic!("unexpected {query}"),
                |_, _| {
                    json!({ "id": 7, "full_name": SLUG,
                        "permissions": { "admin": true, "maintain": true } })
                },
            );
            github.account = Some(GithubCredentials {
                user: user.into(),
                host: "github.com".into(),
                token: AccountToken::Given("t".into()),
            });
            let answer = gate.confirm(&github, SLUG).await;
            answer.map_err(|e| e.to_string())
        };
        let changed = |answer: Result<(), String>| {
            let why = answer.unwrap_err();
            assert!(why.contains("mcbelton/proofkin are protected"), "{why}");
            assert!(why.contains("changed"), "{why}");
        };
        changed(confirmed("releaser").await);
        let shop = repository(&profile, Some(SLUG)).unwrap();
        crate::tracker::testing::connect(&profile, shop, "releaser");
        assert_eq!(confirmed("Releaser").await, Ok(()));
        changed(confirmed("other").await);
    }

    #[tokio::test]
    async fn the_release_role_is_admin_or_maintain_under_the_name_and_id_github_returns() {
        let answer = |admin: Value, maintain: Value| {
            json!({
                "id": 42,
                "full_name": "mcbelton/proofkin",
                "permissions": { "admin": admin, "maintain": maintain, "push": true },
            })
        };
        let asked = async |answer: Value| {
            let github = Fake::new(
                |query, _| panic!("unexpected {query}"),
                move |call, _| {
                    assert_eq!(call, "GET repos/acme/old-name");
                    answer.clone()
                },
            );
            release_role(&github, "acme/old-name").await
        };
        for (admin, maintain, allowed) in [
            (true, false, true),
            (false, true, true),
            (false, false, false),
        ] {
            let role = asked(answer(json!(admin), json!(maintain))).await.unwrap();
            let expected = Role {
                id: 42,
                repo: "mcbelton/proofkin".into(),
                allowed,
            };
            assert_eq!(role, expected);
        }
        let without = |field: &str| {
            let mut answer = answer(json!(true), json!(true));
            answer.as_object_mut().unwrap().remove(field);
            answer
        };
        for (unclear, why) in [
            (Value::Null, "no repository id"),
            (without("id"), "no repository id"),
            (without("full_name"), "no repository name"),
            (without("permissions"), "the admin role"),
            (answer(json!("true"), json!(true)), "the admin role"),
            (answer(json!(true), Value::Null), "the maintain role"),
        ] {
            let error = format!("{:#}", asked(unclear).await.unwrap_err());
            assert!(error.contains("acme/old-name"), "{error}");
            assert!(error.contains(why), "{error}");
        }
    }

    #[tokio::test]
    async fn publish_refuses_an_existing_tag_or_a_commit_whose_ci_is_not_green_and_tags_nothing() {
        async fn refused(github: Fake, request: Publish) -> String {
            let err = publish(&github, "acme/shop", &request, &mut |_| {})
                .await
                .unwrap_err();
            assert!(
                !github.calls().iter().any(|c| c.starts_with("POST")),
                "tagged: {:?}",
                github.calls()
            );
            format!("{err:#}")
        }
        let never = |call: &str, _: &Value| -> Value { panic!("unexpected {call}") };
        let wait = Duration::from_secs(60);

        let tagged = Fake::new(
            |_, _| target(json!({ "target": { "oid": "tagobject", "target": { "oid": HEAD } } })),
            never,
        );
        assert_eq!(
            refused(tagged, request(None, wait)).await,
            "acme/shop already has tag v1.3.0 (on commit 1234567). Nothing was tagged: choose \
             another version"
        );

        let failed = json!({ "state": "FAILURE", "contexts": { "nodes": [
            { "name": "test", "status": "COMPLETED", "conclusion": "FAILURE" },
            { "name": "fmt", "status": "COMPLETED", "conclusion": "SUCCESS" },
            { "name": "clippy", "status": "IN_PROGRESS", "conclusion": null },
            { "context": "ci/legacy", "state": "ERROR" },
        ] } });
        assert_eq!(
            refused(Fake::new(untagged(failed), never), request(None, wait)).await,
            "main's CI isn't green on commit 1234567: its checks failed (test: failure, \
             clippy: in progress, ci/legacy: error). Nothing was tagged"
        );
        let pending = json!({ "state": "PENDING", "contexts": { "nodes": [
            { "name": "test", "status": "QUEUED", "conclusion": null },
        ] } });
        assert_eq!(
            refused(Fake::new(untagged(pending), never), request(None, wait)).await,
            "main's CI isn't green on commit 1234567: its checks haven't finished (test: \
             queued). Nothing was tagged"
        );
        assert_eq!(
            refused(Fake::new(untagged(Value::Null), never), request(None, wait)).await,
            "main's CI isn't green on commit 1234567: no checks ran on it. Nothing was tagged"
        );

        // A named commit must be on the default branch, and its CI green.
        let compare = format!("GET repos/acme/shop/compare/{OTHER}...main");
        let off_main = {
            let compare = compare.clone();
            move |call: &str, _: &Value| {
                assert_eq!(call, compare);
                json!({ "status": "diverged" })
            }
        };
        assert_eq!(
            refused(
                Fake::new(untagged(green()), off_main),
                request(Some("ABCDEF0"), wait)
            )
            .await,
            "commit abcdef0 isn't on main, acme/shop's default branch (diverged). Nothing was \
             tagged"
        );
        let on_main = |_: &str, _: &Value| json!({ "status": "ahead" });
        let red_on_main = Fake::new(
            untagged(json!({ "state": "FAILURE", "contexts": { "nodes": [] } })),
            on_main,
        );
        assert_eq!(
            refused(red_on_main, request(Some("abcdef0"), wait)).await,
            "main's CI isn't green on commit abcdef0: its checks failed. Nothing was tagged"
        );

        let mut bad = request(None, wait);
        bad.version = "1.3".into();
        assert_eq!(
            refused(Fake::new(untagged(green()), never), bad).await,
            "\"1.3\" isn't a version like v1.2.3"
        );
        let mut empty = request(None, wait);
        empty.notes = " \n".into();
        assert_eq!(
            refused(Fake::new(untagged(green()), never), empty).await,
            "the notes are empty: write the release's notes in the file --notes names"
        );
    }

    #[tokio::test]
    async fn publish_stops_before_publishing_if_workflow_fails_or_times_out_or_assets_differ() {
        async fn unpublished(github: &Fake, wait: Duration) -> String {
            let err = publish(github, "acme/shop", &request(None, wait), &mut |_| {})
                .await
                .unwrap_err();
            assert!(github.called("POST repos/acme/shop/git/refs"), "tagged");
            assert!(
                !github.calls().iter().any(|c| c.starts_with("PATCH")),
                "published: {:?}",
                github.calls()
            );
            format!("{err:#}")
        }
        let hour = Duration::from_secs(3600);
        let prefix = "tag v1.3.0 is on commit 1234567 of acme/shop, but its release isn't \
                      published: ";

        let failed = Fake::new(
            untagged(green()),
            rest_after_tagging(finished("failure"), ASSETS),
        );
        assert_eq!(
            unpublished(&failed, hour).await,
            format!(
                "{prefix}the release workflow failed: release (failure: \
                 https://github.com/acme/shop/actions/runs/release)"
            )
        );

        let slow = Fake::new(
            untagged(green()),
            rest_after_tagging(
                vec![json!([run("release", "v1.3.0", "queued", None)])],
                ASSETS,
            ),
        );
        assert_eq!(
            unpublished(&slow, Duration::ZERO).await,
            format!(
                "{prefix}the release workflow didn't finish within 0 min: \
                 https://github.com/acme/shop/actions/runs/release"
            )
        );
        let none = Fake::new(
            untagged(green()),
            rest_after_tagging(vec![json!([])], ASSETS),
        );
        assert_eq!(
            unpublished(&none, Duration::ZERO).await,
            format!("{prefix}no workflow started for tag v1.3.0 within 0 min")
        );

        let sums = format!(
            "{}  shop-linux.tar.gz\n{}  shop-macos.tar.gz\n",
            sha256_hex(b"another build"),
            sha256_hex(b"mac build"),
        );
        let mismatched = Fake::new(
            untagged(green()),
            rest_after_tagging(finished("success"), ASSETS),
        )
        .with_file(1, sums.as_bytes())
        .with_file(2, b"linux build")
        .with_file(3, b"#!/bin/sh");
        assert_eq!(
            unpublished(&mismatched, hour).await,
            format!(
                "{prefix}the release's assets don't match its SHA256SUMS: shop-linux.tar.gz's \
                 checksum isn't the one in SHA256SUMS; install.sh isn't in SHA256SUMS; \
                 SHA256SUMS lists shop-macos.tar.gz, which the release lacks. The release was \
                 left as its workflow made it"
            )
        );
    }

    #[tokio::test]
    async fn publish_without_sha256sums_says_the_assets_were_not_checked() {
        let github = Fake::new(
            untagged(green()),
            rest_after_tagging(finished("success"), &[(2, "shop-linux.tar.gz")]),
        );
        let mut said = Vec::new();

        let published = publish(
            &github,
            "acme/shop",
            &request(None, Duration::from_secs(3600)),
            &mut |line| said.push(line),
        )
        .await
        .unwrap();

        assert_eq!(published.checked, None);
        assert!(!github.calls().iter().any(|c| c.starts_with("DOWNLOAD")));
        assert!(github.called("PATCH repos/acme/shop/releases/7"));
        assert!(
            said.contains(&"release v1.3.0 has no SHA256SUMS: its assets weren't checked".into()),
            "{said:?}"
        );
    }
}
