//! GitHub: a profile signs in with an account of the GitHub CLI, links repositories
//! (cloned with that account into `~/.proofkin-repos/<profile>/<name>` and shared with
//! peers as a folder with a git worktree per task), keeps them in sync, pushes the
//! branches agents' tasks committed to (`p2p/...`) and opens pull requests.
//!
//! An account's token is asked of the GitHub CLI when each call, push or fetch starts, never
//! before ([`AccountToken`]): gh renews an expired one as it answers. Its answer serves only
//! the calls that wait for it then, so a new sign-in is used by the next call. If GitHub refuses
//! the token, gh is asked again and the call made once more.
//!
//! The token never appears on a command line or in the clone's `.git/config`: git
//! gets it as an HTTP header through `GIT_CONFIG_*` environment variables (like
//! `actions/checkout`), and the GitHub CLI through `GH_TOKEN`.

use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::gh_auth::GhCli;
use crate::profile::{DEFAULT_GITHUB_HOST, INHERITED_CREDENTIAL_VARS, validate_name};
use crate::protocol::ReadyPullRequest;
use crate::pulls::{ChecksVerdict, ChecksWait, ci, reviews};
use crate::tracker::{Api, GhApi, Reply};
use crate::workers::follow::{self, Followed};

mod batches;
mod branches;
mod ci_start;
pub mod clones;
mod git;
pub(crate) mod jobs;
mod labeled;
mod proof;
mod pull_requests;
pub mod rate_limit;
mod transient;

pub(crate) use batches::BatchBuild;
use branches::local_git;
pub use branches::{
    BranchChanges, BranchCommit, BranchPr, BranchState, ClosingPr, FileChange, MAX_DIFF_BYTES,
    TaskBranch, branch_changes, branch_states, task_branches,
};
pub use ci_start::{ActionsStatus, CI_START_WAIT, CiNotStarted, NotStartedWhy, actions_status};
pub use git::{CloneUpdate, TaskBase};
pub(crate) use git::{PUSH_PROGRESS, PushRefused, first_line, no_hooks_path};
pub use jobs::JobRerun;
pub(crate) use labeled::{LABELED_CHECKS_WAIT, LabeledChecks};
pub use proof::{Proof, ProofContext, branch_proof};
pub(crate) use pull_requests::{
    BranchUpdate, CHECKS_FAILED, MergeRefusal, OpenReviewThread, PlanMergeCheck, PullState,
    QueueState, ReviewPull, UnattendedPull, UnattendedSeen, UpdatedHead, pull_head_author,
    update_pull_branch, updated_head,
};
pub use pull_requests::{MergeStart, StillMay, login_ok};
use pull_requests::{full_commit_id, safe_branch};
pub(crate) use transient::{
    Repeat, Transient, UNREADABLE, http_status, retry_transient, retry_wait, secondary_rate_limit,
    unparsable_json, unreadable,
};

/// An account of GitHub: the calls, pushes and fetches made with it run as `user`, and fail
/// when there is no token for it. No other account's is used instead.
#[derive(Clone)]
pub struct GithubCredentials {
    pub user: String,
    pub host: String,
    pub token: AccountToken,
}

/// Where the token of a [`GithubCredentials`] comes from.
#[derive(Clone)]
pub enum AccountToken {
    /// A token the owner gave Proofkin, used as it is.
    Given(String),
    /// The account's sign-in to this GitHub CLI, asked for each use.
    Gh(GhCli),
}

impl AccountToken {
    /// The token of `user` on `host`, for one use: ask again for the next. gh renews an
    /// expired one before it answers.
    pub async fn read(&self, host: &str, user: &str) -> Result<String> {
        match self {
            Self::Given(token) => Ok(token.clone()),
            Self::Gh(gh) => Ok(gh.token(host, user).await?.into_string()),
        }
    }

    /// What `call` gets with the token of `user` on `host`. If that says the token was
    /// `refused`, gh is asked again and `call` runs once more, also when gh gives the same
    /// token. One the owner gave isn't tried again.
    pub(crate) async fn call<T, Fut>(
        &self,
        host: &str,
        user: &str,
        refused: impl Fn(&T) -> bool,
        mut call: impl FnMut(String) -> Fut,
    ) -> Result<T>
    where
        Fut: Future<Output = Result<T>>,
    {
        let answer = call(self.read(host, user).await?).await?;
        if matches!(self, Self::Given(_)) || !refused(&answer) {
            return Ok(answer);
        }
        crate::gh_auth::refused();
        call(self.read(host, user).await?).await
    }
}

/// Whether GitHub refused the token of the gh command that gave `out` (401).
pub(crate) fn token_refused(out: &Output) -> bool {
    if out.status.success() {
        return false;
    }
    let first = out.stdout.split(|b| *b == b'\n').next().unwrap_or_default();
    let first = String::from_utf8_lossy(first);
    let mut words = first.split_whitespace();
    let answered =
        words.next().is_some_and(|w| w.starts_with("HTTP/")) && words.next() == Some("401");
    answered || String::from_utf8_lossy(&out.stderr).contains("HTTP 401")
}

impl From<String> for AccountToken {
    fn from(token: String) -> Self {
        Self::Given(token)
    }
}

impl From<&str> for AccountToken {
    fn from(token: &str) -> Self {
        Self::Given(token.to_owned())
    }
}

impl PartialEq for AccountToken {
    /// Whether both give one account the same token.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Given(ours), Self::Given(theirs)) => ours == theirs,
            (Self::Gh(_), Self::Gh(_)) => true,
            _ => false,
        }
    }
}

impl std::fmt::Debug for AccountToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Given(_) => "<redacted>",
            Self::Gh(_) => "<asked of gh>",
        })
    }
}

impl std::fmt::Debug for GithubCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubCredentials")
            .field("user", &self.user)
            .field("host", &self.host)
            .field("token", &self.token)
            .finish()
    }
}

/// A repository linked to a profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repo {
    /// Folder name peers use (the share name).
    pub name: String,
    /// `owner/repo`.
    pub slug: String,
    pub host: String,
    pub path: PathBuf,
    /// The branch the clone tracks (the repository's default branch).
    pub branch: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoStore {
    #[serde(default)]
    pub repos: Vec<Repo>,
}

impl RepoStore {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    pub fn get(&self, name: &str) -> Result<&Repo> {
        self.repos
            .iter()
            .find(|r| r.name == name)
            .with_context(|| format!("there is no linked repository '{name}' (see repo list)"))
    }
}

/// How recently a linked repository's clone may have fetched its branch for a task to
/// start in it without fetching the branch again.
pub const FETCH_AGE: std::time::Duration = std::time::Duration::from_secs(60);

/// Where a repository's GitHub Actions workflows are.
pub const WORKFLOWS_DIR: &str = ".github/workflows";

/// A GitHub `owner/repo` without a host, URL or other decoration.
pub fn valid_repo_slug(slug: &str) -> bool {
    slug.split_once('/').is_some_and(|(owner, repo)| {
        !owner.is_empty()
            && owner
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            && !matches!(repo.as_bytes(), [] | [b'.'] | [b'.', b'.'])
            && repo
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    })
}

/// `(host, owner/repo)` from `owner/repo`, `host/owner/repo` or an https URL.
pub fn parse_repo(input: &str, default_host: &str) -> Result<(String, String)> {
    let trimmed = input
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .trim_end_matches(".git");
    let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
    let (host, owner, repo) = match parts.as_slice() {
        [owner, repo] => (default_host, *owner, *repo),
        [host, owner, repo] if host.contains('.') => (*host, *owner, *repo),
        _ => bail!("expected owner/repo or https://{default_host}/owner/repo, got {input:?}"),
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    // Only a repository's name may start with a dot, such as acme/.github.
    let dotted = owner.starts_with('.') || host.starts_with('.') || matches!(repo, "." | "..");
    if dotted || !ok(owner) || !ok(repo) || !ok(host) {
        bail!("{input:?} is not a valid repository");
    }
    Ok((host.to_owned(), format!("{owner}/{repo}")))
}

/// [`parse_repo`] for a repository to link: its host in lower case, `www.github.com` as
/// github.com, and any spelling of `profile_host` as the profile has it.
pub(crate) fn parse_link(input: &str, profile_host: &str) -> Result<(String, String)> {
    let (host, slug) = parse_repo(input, profile_host)?;
    let host = canonical_host(&host);
    if host == canonical_host(profile_host) {
        return Ok((profile_host.to_owned(), slug));
    }
    Ok((host, slug))
}

/// `host` in lower case, `www.github.com` as github.com: as a linked repository has it.
pub(crate) fn canonical_host(host: &str) -> String {
    let host = host.to_ascii_lowercase();
    if host == "www.github.com" {
        DEFAULT_GITHUB_HOST.to_owned()
    } else {
        host
    }
}

/// GitHub CLI accounts signed in on this machine, with their token's scopes. gh renews expired
/// sign-ins as it lists them, so it is asked in its turn, like for a token.
pub fn gh_accounts() -> Vec<crate::gh_auth::GhAccount> {
    GhCli::new().accounts_blocking().unwrap_or_default()
}

/// [`gh_accounts`] for the web UI's cards, which look at them often: gh's answer serves them all
/// for up to `max_age`, 30 seconds at most, or until [`forget_gh_accounts`].
pub(crate) fn kept_gh_accounts(max_age: Duration) -> Vec<crate::gh_auth::GhAccount> {
    GhCli::new()
        .kept_accounts_blocking(max_age)
        .unwrap_or_default()
}

/// Has the next [`kept_gh_accounts`] ask gh again.
pub(crate) fn forget_gh_accounts() {
    GhCli::new().forget_accounts();
}

/// The GitHub CLI (`PROOFKIN_GH` overrides it, e.g. for tests).
pub(crate) fn gh_program() -> PathBuf {
    crate::profile::env_setting_os("GH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("gh"))
}

/// gh 2.108 refuses raw responses containing terminal escapes even when piped. Older
/// versions already pass them through, but reject the flag before making the request.
#[derive(Default)]
pub(crate) struct RawApi {
    lacks_flag: AtomicBool,
}

pub(crate) static RAW_API: RawApi = RawApi {
    lacks_flag: AtomicBool::new(false),
};

impl RawApi {
    pub(crate) async fn read<'a, Fut>(
        &self,
        args: &[&'a str],
        mut run: impl FnMut(Vec<&'a str>) -> Fut,
    ) -> Result<Output>
    where
        Fut: Future<Output = Result<Output>>,
    {
        const FLAG: &str = "--allow-escape-sequences";
        if !self.lacks_flag.load(Ordering::Relaxed) {
            let mut flagged = args.to_vec();
            flagged.push(FLAG);
            let out = run(flagged).await?;
            // A flag error precedes any request. Don't mistake text quoted by a failed
            // request for a diagnostic about this installation of gh.
            if out.status.success() || !out.stdout.is_empty() {
                return Ok(out);
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            let first = stderr.trim().lines().next().unwrap_or_default().trim_end();
            let message = first.strip_prefix("gh: ").unwrap_or(first);
            if message.strip_prefix("unknown flag: ") != Some(FLAG) {
                return Ok(out);
            }
            self.lacks_flag.store(true, Ordering::Relaxed);
        }
        run(args.to_vec()).await
    }
}

impl GithubCredentials {
    /// The account's token as it is now, for one use ([`AccountToken::read`]).
    pub async fn token(&self) -> Result<String> {
        self.token.read(&self.host, &self.user).await
    }

    /// These, once a token for them could be read: for work that shouldn't start without one.
    /// The token isn't in them: each use asks for it again.
    pub async fn with_token(self) -> Result<Self> {
        self.token().await?;
        Ok(self)
    }

    /// [`AccountToken::call`] for this account.
    pub(crate) async fn call<T, Fut>(
        &self,
        refused: impl Fn(&T) -> bool,
        call: impl FnMut(String) -> Fut,
    ) -> Result<T>
    where
        Fut: Future<Output = Result<T>>,
    {
        self.token.call(&self.host, &self.user, refused, call).await
    }

    /// What the gh command that `run` runs says. `run` gets one that acts as the account, and
    /// another with a new token if GitHub refused the first's.
    pub(crate) async fn with_gh<Fut>(&self, mut run: impl FnMut(Command) -> Fut) -> Result<Output>
    where
        Fut: Future<Output = Result<Output>>,
    {
        self.call(token_refused, |token| run(self.gh_command(&token)))
            .await
    }

    /// A gh command that acts as the account with its `token`, to run now.
    pub(crate) fn gh_command(&self, token: &str) -> Command {
        let mut cmd = Command::new(gh_program());
        for var in INHERITED_CREDENTIAL_VARS {
            Command::env_remove(&mut cmd, var);
        }
        Command::envs(
            &mut cmd,
            [
                ("GH_TOKEN", token),
                ("GH_ENTERPRISE_TOKEN", token),
                ("GH_HOST", self.host.as_str()),
                ("GH_PROMPT_DISABLED", "1"),
            ],
        );
        cmd.stdin(Stdio::null()).kill_on_drop(true);
        cmd
    }
}

/// A folder name for `slug` (`owner/web-app` -> `web-app`, `owner/.github` -> `github`).
pub fn default_name(slug: &str) -> Result<String> {
    let name = slug.rsplit('/').next().unwrap_or(slug);
    let name = name.trim_start_matches('.').replace('.', "-");
    validate_name(&name).with_context(|| format!("pick a name with --as for {slug}"))?;
    Ok(name)
}

/// Links `input` (`owner/repo` or a URL) to `profile`: clones it with the profile's
/// GitHub account and shares it as folder `name` (default: the repository name)
/// with a worktree per task. Returns the repository and the profile's new shares.
pub async fn link(
    profile: &crate::Profile,
    input: &str,
    name: Option<&str>,
    access: crate::Access,
    checks: std::collections::BTreeMap<String, String>,
) -> Result<(Repo, crate::shares::ShareStore)> {
    let creds = profile.github()?;
    let (host, slug) = parse_link(input, &creds.host)?;
    if host != creds.host {
        bail!(
            "{slug} is on {host}, but profile '{}' is signed in to {}",
            profile.name,
            creds.host
        );
    }
    let url = creds.url(&slug);
    link_url(profile, &creds, &url, &host, &slug, name, access, checks).await
}

/// [`link`] from an explicit clone URL. A work repository is cloned only where this machine is
/// company-managed for `profile`, whatever asks for it (see
/// [`crate::work_guard::check_clone`], #2311); elsewhere it is refused, saying why.
#[allow(clippy::too_many_arguments)]
pub async fn link_url(
    profile: &crate::Profile,
    creds: &GithubCredentials,
    url: &str,
    host: &str,
    slug: &str,
    name: Option<&str>,
    access: crate::Access,
    checks: std::collections::BTreeMap<String, String>,
) -> Result<(Repo, crate::shares::ShareStore)> {
    let repo = crate::repo_account::RepoRef {
        host: host.to_owned(),
        slug: slug.to_owned(),
    };
    crate::work_guard::check_clone(profile, &repo, false)?;
    link_url_unchecked(profile, creds, url, host, slug, name, access, checks).await
}

/// [`link_url`] without its check that a work repository stays on a managed machine: only for a
/// copy no member works in or gets, as the owner's own reading copy that Connect a repository
/// reads (see [`crate::repo_connect`]).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn link_url_unchecked(
    profile: &crate::Profile,
    creds: &GithubCredentials,
    url: &str,
    host: &str,
    slug: &str,
    name: Option<&str>,
    access: crate::Access,
    checks: std::collections::BTreeMap<String, String>,
) -> Result<(Repo, crate::shares::ShareStore)> {
    let name = match name {
        Some(n) => {
            validate_name(n).context("invalid folder name")?;
            n.to_owned()
        }
        None => default_name(slug)?,
    };
    let mut repos = RepoStore::load(&profile.repos_path())?;
    if repos.repos.iter().any(|r| r.name == name) {
        bail!("a repository named '{name}' is already linked");
    }
    let available = |shares: &crate::shares::ShareStore| -> Result<()> {
        if shares.get(&name).is_some() {
            bail!(
                "profile '{}' already shares a folder named '{name}'; pick another name",
                profile.name
            );
        }
        Ok(())
    };
    available(&profile.shares()?)?;
    let path = profile.repos_dir().join(&name);
    let branch = creds.clone_into(url, &path).await?;
    let (path, shares) = profile.update_shares(|shares| {
        available(shares)?;
        Ok(shares
            .add_with(&name, &path, access, checks, true)?
            .path
            .clone())
    })?;
    let repo = Repo {
        name,
        slug: slug.to_owned(),
        host: host.to_owned(),
        path,
        branch,
    };
    repos.repos.push(repo.clone());
    repos.save(&profile.repos_path())?;
    Ok((repo, shares))
}

/// Unlinks repository `name`: stops sharing it and forgets it; with `delete`, also
/// removes the clone. Returns the profile's new shares, and what that came to on its digital
/// workers that share it too (the owner's agent is told of it when the clone can't be removed).
pub fn unlink(
    profile: &crate::Profile,
    name: &str,
    delete: bool,
) -> Result<(crate::shares::ShareStore, Followed)> {
    let mut repos = RepoStore::load(&profile.repos_path())?;
    let repo = repos.get(name)?.clone();
    repos.repos.retain(|r| r.name != name);
    repos.save(&profile.repos_path())?;
    // A skill drafted for it goes too; its saved skill goes with its share.
    let _ = crate::repo_skill::remove_draft(&profile.dir, name);
    let (_, shares, followed) = follow::update_shares(profile, |shares| shares.remove(name))?;
    if delete && let Err(e) = delete_clone(profile, &repo) {
        let _ = followed.tell(profile);
        return Err(e);
    }
    Ok((shares, followed))
}

fn delete_clone(profile: &crate::Profile, repo: &Repo) -> Result<()> {
    // Linked paths are canonical, but the profile can be opened through a path alias.
    let repos_dir = profile.repos_dir();
    let root = repos_dir
        .canonicalize()
        .with_context(|| format!("resolving {}", repos_dir.display()))?;
    let path = repo
        .path
        .canonicalize()
        .with_context(|| format!("resolving {}", repo.path.display()))?;
    if path != root && path.starts_with(&root) {
        std::fs::remove_dir_all(&repo.path)
            .with_context(|| format!("removing {}", repo.path.display()))?;
    }
    Ok(())
}

/// The default host for repositories (github.com).
pub fn default_host() -> &'static str {
    DEFAULT_GITHUB_HOST
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_names_are_parsed_strictly() {
        let gh = "github.com";
        assert_eq!(
            parse_repo("mcbelton/proofkin", gh).unwrap(),
            (gh.into(), "mcbelton/proofkin".into())
        );
        assert_eq!(
            parse_repo("https://github.com/mcbelton/proofkin.git", gh).unwrap(),
            (gh.into(), "mcbelton/proofkin".into())
        );
        assert_eq!(
            parse_repo("corp.ghe.com/team/app", gh).unwrap(),
            ("corp.ghe.com".into(), "team/app".into())
        );
        for (dotted, host) in [
            ("acme/.github", gh),
            ("corp.ghe.com/acme/.github", "corp.ghe.com"),
            ("https://corp.ghe.com/acme/.github.git", "corp.ghe.com"),
        ] {
            assert_eq!(
                parse_repo(dotted, gh).unwrap(),
                (host.into(), "acme/.github".into())
            );
        }
        for bad in [
            "proofkin",
            "a/b/c/d",
            "owner/../x",
            "owner/..",
            "corp.ghe.com/owner/.",
            "corp.ghe.com/.owner/x",
            ".ghe.com/owner/x",
            "owner/.git",
            "owner/re po",
            "https://github.com/o/r?x=1",
            "-x/../y",
        ] {
            assert!(parse_repo(bad, gh).is_err(), "{bad}");
        }
        assert_eq!(default_name("owner/web.app").unwrap(), "web-app");
        assert_eq!(default_name("owner/.github").unwrap(), "github");
        let creds = GithubCredentials {
            user: "u".into(),
            host: "github.com".into(),
            token: "s3cret".into(),
        };
        assert!(!format!("{creds:?}").contains("s3cret"));
    }

    /// GitHub may refuse a token it takes again a moment later.
    #[tokio::test]
    async fn a_refused_call_is_made_once_more_also_with_the_same_token_of_ghs() {
        let dir = tempfile::tempdir().unwrap();
        let fake = crate::gh_auth::expiring_gh::ExpiringGh::new(dir.path());
        fake.sign_in("github.com", "octo", None);
        let (program, prefix) = fake.command();
        let gh = GhCli::with_program(program, prefix).with_locks(fake.locks());
        let calls = async |token: &AccountToken, refusals: usize| {
            let mut tokens = Vec::new();
            let call = |token| {
                tokens.push(token);
                let status = if tokens.len() > refusals { 200 } else { 401 };
                async move { Ok(status) }
            };
            let refused = |status: &i32| *status == 401;
            let status = token.call("github.com", "octo", refused, call).await;
            (status.unwrap(), tokens)
        };
        let same = vec![fake.kept_token("github.com", "octo"); 2];
        let from_gh = AccountToken::Gh(gh);
        assert_eq!(calls(&from_gh, 1).await, (200, same.clone()));
        assert_eq!(calls(&from_gh, usize::MAX).await, (401, same));
        assert_eq!(fake.report().asked, 4);
        let given = AccountToken::from("s3cret");
        let once = vec!["s3cret".to_owned()];
        assert_eq!(calls(&given, usize::MAX).await, (401, once));
    }
}
