//! GitHub: a profile signs in with an account of the GitHub CLI, links repositories
//! (cloned with that account into `~/.proofkin-repos/<profile>/<name>` and shared with
//! peers as a folder with a git worktree per task), keeps them in sync, pushes the
//! branches agents' tasks committed to (`p2p/...`) and opens pull requests.
//!
//! The token never appears on a command line or in the clone's `.git/config`: git
//! gets it as an HTTP header through `GIT_CONFIG_*` environment variables (like
//! `actions/checkout`), and the GitHub CLI through `GH_TOKEN`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::profile::{DEFAULT_GITHUB_HOST, INHERITED_CREDENTIAL_VARS, validate_name};
use crate::protocol::ReadyPullRequest;
use crate::pulls::{ChecksVerdict, ChecksWait, ci, reviews};
use crate::tracker::{Api, GhApi, Reply};

pub mod rate_limit;

#[derive(Clone)]
pub struct GithubCredentials {
    pub user: String,
    pub host: String,
    pub token: String,
}

impl std::fmt::Debug for GithubCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubCredentials")
            .field("user", &self.user)
            .field("host", &self.host)
            .field("token", &"<redacted>")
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

/// Serializes clone updates and lets a task pin the base from its own fetch.
static UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PUSH_RETRY_DELAYS: &[u64] = &[5, 15, 45];

/// How long a push waits before it tries again after `secs` of [`PUSH_RETRY_DELAYS`]:
/// `PROOFKIN_TEST_PUSH_RETRY_MS_PER_S` milliseconds per second in tests, which keeps the waits'
/// proportions and what the push reports.
fn push_retry_wait(secs: u64) -> Duration {
    std::env::var("PROOFKIN_TEST_PUSH_RETRY_MS_PER_S")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map_or(Duration::from_secs(secs), |ms| {
            Duration::from_millis(secs.saturating_mul(ms))
        })
}

/// A transient push refusal that lasted through all the push's own retries.
#[derive(Debug)]
pub(crate) struct PushRefused {
    pub reason: String,
    stderr: String,
}

impl std::fmt::Display for PushRefused {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "git push failed: {}", self.stderr)
    }
}

impl std::error::Error for PushRefused {}

tokio::task_local! {
    /// Retry notices belong to the current pull request step, not to concurrent pushes.
    pub(crate) static PUSH_PROGRESS: Box<dyn Fn(String) + Send + Sync>;
}

/// What bringing a folder's clone up to date did as a task was about to start in it (see
/// [`GithubCredentials::update_clone`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloneUpdate {
    /// The folder isn't a linked repository's clone: it is left as it is.
    NotLinked,
    /// The clone has the repository's latest commit, `head`.
    Current { head: String },
    /// The clone was fast-forwarded `commits` commits, to the repository's latest, `head`.
    Moved { head: String, commits: u64 },
    /// The clone was left at its commit `head`, because `why`.
    Kept { head: String, why: String },
}

/// What fetching a task worktree's repository before its checks found.
#[derive(Debug)]
pub enum TaskBase {
    /// The folder isn't linked, or its repository has no newer commits for the task.
    Unchanged,
    /// The task can move forward to `head` (a full object ID), `commits` commits ahead.
    Moved { head: String, commits: u64 },
    /// The task's base is kept as it is, because `why`.
    Kept { why: String },
}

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
            && !s.starts_with('.')
    };
    if !ok(owner) || !ok(repo) || !ok(host) {
        bail!("{input:?} is not a valid repository");
    }
    Ok((host.to_owned(), format!("{owner}/{repo}")))
}

/// GitHub CLI accounts signed in on this machine, with their token's scopes.
pub fn gh_accounts() -> Vec<crate::gh_auth::GhAccount> {
    let out = std::process::Command::new(gh_program())
        .args(["auth", "status", "--json", "hosts"])
        .stdin(Stdio::null())
        .output();
    let Ok(out) = out else { return Vec::new() };
    let hosts: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    crate::gh_auth::parse_accounts(&hosts)
}

/// The GitHub CLI (`PROOFKIN_GH` overrides it, e.g. for tests).
pub(crate) fn gh_program() -> PathBuf {
    crate::profile::env_setting_os("GH")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("gh"))
}

impl GithubCredentials {
    pub(crate) fn gh_command(&self) -> Command {
        let mut cmd = Command::new(gh_program());
        for var in INHERITED_CREDENTIAL_VARS {
            Command::env_remove(&mut cmd, var);
        }
        Command::envs(
            &mut cmd,
            [
                ("GH_TOKEN", self.token.as_str()),
                ("GH_ENTERPRISE_TOKEN", self.token.as_str()),
                ("GH_HOST", self.host.as_str()),
                ("GH_PROMPT_DISABLED", "1"),
            ],
        );
        cmd.stdin(Stdio::null()).kill_on_drop(true);
        cmd
    }

    /// git configuration (through the environment) that authenticates to the host.
    pub(crate) fn git_env(&self) -> Vec<(String, String)> {
        let basic =
            data_encoding::BASE64.encode(format!("x-access-token:{}", self.token).as_bytes());
        vec![
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            (
                "GIT_CONFIG_KEY_0".into(),
                format!("http.https://{}/.extraheader", self.host),
            ),
            (
                "GIT_CONFIG_VALUE_0".into(),
                format!("AUTHORIZATION: basic {basic}"),
            ),
        ]
    }

    async fn git(&self, dir: Option<&Path>, args: &[&str]) -> Result<String> {
        self.run_git(dir, args, &[]).await
    }

    async fn push_refs(&self, dir: &Path, args: &[&str]) -> Result<()> {
        self.run_git(Some(dir), args, PUSH_RETRY_DELAYS)
            .await
            .map(drop)
    }

    async fn run_git(
        &self,
        dir: Option<&Path>,
        args: &[&str],
        retry_delays: &[u64],
    ) -> Result<String> {
        // Like PROOFKIN_GH, PROOFKIN_GIT can select a fake in integration tests.
        let git = crate::profile::env_setting_os("GIT").unwrap_or_else(|| "git".into());
        let mut cmd = Command::new(git);
        if let Some(dir) = dir {
            cmd.arg("-C").arg(dir);
        }
        cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
        for var in INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd.envs(self.git_env());
        let mut delays = retry_delays.iter().copied();
        loop {
            let out = cmd.output().await.context("running git")?;
            if out.status.success() {
                return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            if let Some(refusal) = crate::github_policy::Refusal::of(&stderr) {
                // An enterprise policy refusal doesn't pass by waiting: say what to do.
                bail!(
                    "git {} failed: {refusal}",
                    args.first().copied().unwrap_or_default(),
                );
            }
            let Some(reason) = (!retry_delays.is_empty())
                .then(|| push_retry_reason(&stderr))
                .flatten()
            else {
                bail!(
                    "git {} failed: {}",
                    args.first().copied().unwrap_or_default(),
                    stderr.trim()
                );
            };
            let Some(secs) = delays.next() else {
                return Err(PushRefused {
                    reason,
                    stderr: stderr.trim().to_owned(),
                }
                .into());
            };
            let _ = PUSH_PROGRESS.try_with(|report| {
                report(format!(
                    "GitHub refused the push ({reason}); trying again in {secs} s"
                ));
            });
            tokio::time::sleep(push_retry_wait(secs)).await;
        }
    }

    /// The https URL of `slug` on this account's host.
    pub fn url(&self, slug: &str) -> String {
        format!("https://{}/{slug}.git", self.host)
    }

    /// Clones `url` into `dir` (which must not exist); returns the checked-out branch.
    pub async fn clone_into(&self, url: &str, dir: &Path) -> Result<String> {
        if dir.exists() {
            bail!("{} already exists", dir.display());
        }
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        self.clone_into_empty(url, dir).await
    }

    /// Commits every file in `dir` (not a repository yet) as the first commit of branch
    /// `main`, by this account, and pushes it to `url`: a new, empty repository.
    pub async fn push_first_commit(&self, dir: &Path, url: &str, message: &str) -> Result<()> {
        let name = format!("user.name={}", self.user);
        let email = format!("user.email={}@users.noreply.{}", self.user, self.host);
        self.git(Some(dir), &["init", "-q"]).await?;
        self.git(Some(dir), &["symbolic-ref", "HEAD", "refs/heads/main"])
            .await?;
        self.git(Some(dir), &["add", "-A"]).await?;
        self.git(
            Some(dir),
            &[
                "-c",
                &name,
                "-c",
                &email,
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--no-verify",
                "-m",
                message,
            ],
        )
        .await?;
        self.push_refs(dir, &["push", "-q", url, "HEAD:refs/heads/main"])
            .await
            .with_context(|| format!("pushing the first commit to {url}"))
    }

    /// Clones into a directory the caller reserved and will clean up on failure.
    pub(crate) async fn clone_into_empty(&self, url: &str, dir: &Path) -> Result<String> {
        let target = dir.to_string_lossy().into_owned();
        self.git(None, &["clone", "-q", url, &target])
            .await
            .with_context(|| format!("cloning {url} as {}", self.user))?;
        self.git(Some(dir), &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
    }

    /// Fetches and fast-forwards the clone's branch; returns the new head commit.
    pub async fn sync(&self, repo: &Repo) -> Result<String> {
        self.git(Some(&repo.path), &["fetch", "-q", "--prune", "origin"])
            .await?;
        let upstream = format!("origin/{}", repo.branch);
        self.git(Some(&repo.path), &["merge", "-q", "--ff-only", &upstream])
            .await
            .context("the clone has local changes on its branch; resolve them in the folder")?;
        self.git(Some(&repo.path), &["rev-parse", "--short", "HEAD"])
            .await
    }

    /// Fetches the repository's branch into the clone (`origin/<branch>`) unless the
    /// clone fetched within `max_age`, so the task branches' states are checked against
    /// what the repository has now. Returns whether it fetched.
    pub async fn refresh_base(&self, repo: &Repo, max_age: std::time::Duration) -> Result<bool> {
        let dir = Some(repo.path.as_path());
        let fetched = self
            .git(dir, &["rev-parse", "--git-path", "FETCH_HEAD"])
            .await
            .map(|p| repo.path.join(p))
            .ok()
            .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
            .and_then(|t| t.elapsed().ok());
        if fetched.is_some_and(|age| age < max_age) {
            return Ok(false);
        }
        self.git(dir, &["fetch", "-q", "origin", &repo.branch])
            .await?;
        Ok(true)
    }

    /// Brings `repo`'s clone up to the repository's latest commit on its branch before a
    /// task starts in it: fetches the branch (unless the clone fetched it within
    /// `max_age`) and fast-forwards the clone. The clone is kept as it is when the
    /// repository can't be reached, it has another branch checked out, its branch has
    /// commits the repository's hasn't, or the update would overwrite its local changes.
    pub async fn update_clone(
        &self,
        repo: &Repo,
        max_age: std::time::Duration,
    ) -> Result<CloneUpdate> {
        let _lock = UPDATE_LOCK.lock().await;
        let dir = Some(repo.path.as_path());
        let head = self.git(dir, &["rev-parse", "--short", "HEAD"]).await?;
        let kept = |why: String| {
            Ok(CloneUpdate::Kept {
                head: head.clone(),
                why,
            })
        };
        if let Err(why) = self.fetch_branch(repo, max_age).await {
            return kept(why);
        }
        let branch = self
            .git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await?;
        if branch != repo.branch {
            return kept(format!(
                "it has branch {branch} checked out, not {}",
                repo.branch
            ));
        }
        let upstream = format!("origin/{}", repo.branch);
        let ahead = self.commits(&repo.path, &upstream, "HEAD").await?;
        if ahead > 0 {
            return kept(format!(
                "its {} has {ahead} commit{} the repository's hasn't",
                repo.branch,
                if ahead == 1 { "" } else { "s" }
            ));
        }
        let behind = self.commits(&repo.path, "HEAD", &upstream).await?;
        if behind == 0 {
            return Ok(CloneUpdate::Current { head });
        }
        if let Err(e) = self
            .git(dir, &["merge", "-q", "--ff-only", &upstream])
            .await
        {
            let why = format!("{e:#}");
            return kept(if why.contains("would be overwritten") {
                "the update would overwrite its local changes".to_owned()
            } else {
                format!("it couldn't be fast-forwarded ({})", first_line(&e))
            });
        }
        Ok(CloneUpdate::Moved {
            head: self.git(dir, &["rev-parse", "--short", "HEAD"]).await?,
            commits: behind,
        })
    }

    /// Fetches the repository's branch into the clone and returns its commit there
    /// (`origin/<branch>`), for a read-only worktree at what the repository has now. The
    /// clone's checkout is not changed.
    pub(crate) async fn fetched_branch_head(&self, repo: &Repo) -> Result<String> {
        let _lock = UPDATE_LOCK.lock().await;
        self.refresh_base(repo, std::time::Duration::ZERO).await?;
        let upstream = format!("refs/remotes/origin/{}", repo.branch);
        self.git(Some(&repo.path), &["rev-parse", "--verify", &upstream])
            .await
    }

    /// Fetches even if the clone fetched when the task started. Compare the remote branch
    /// with the worktree's base, not the clone's HEAD: another task may have updated the
    /// clone, or the owner may be working in it. The clone's checkout is not changed.
    pub async fn task_base(&self, repo: &Repo, base: &str) -> Result<TaskBase> {
        let _lock = UPDATE_LOCK.lock().await;
        if let Err(why) = self.fetch_branch(repo, std::time::Duration::ZERO).await {
            return Ok(TaskBase::Kept { why });
        }
        let upstream = format!("refs/remotes/origin/{}", repo.branch);
        let head = self
            .git(Some(&repo.path), &["rev-parse", "--verify", &upstream])
            .await?;
        if head == base {
            return Ok(TaskBase::Unchanged);
        }
        let commits = self.commits(&repo.path, base, &head).await?;
        if commits == 0 {
            return Ok(TaskBase::Unchanged);
        }
        if self.commits(&repo.path, &head, base).await? > 0 {
            return Ok(TaskBase::Kept {
                why: format!(
                    "the task's base has commits the repository's {} hasn't",
                    repo.branch
                ),
            });
        }
        Ok(TaskBase::Moved { head, commits })
    }

    async fn fetch_branch(&self, repo: &Repo, max_age: std::time::Duration) -> Result<(), String> {
        self.refresh_base(repo, max_age)
            .await
            .map(drop)
            .map_err(|e| {
                format!(
                    "couldn't fetch the repository's {} ({})",
                    repo.branch,
                    first_line(&e)
                )
            })
    }

    /// How many commits `head` has that `base` does not, in the clone at `dir`.
    async fn commits(&self, dir: &Path, base: &str, head: &str) -> Result<u64> {
        let count = self
            .git(
                Some(dir),
                &["rev-list", "--count", head, &format!("^{base}")],
            )
            .await?;
        count
            .parse()
            .with_context(|| format!("git counted {count:?} commits from {base} to {head}"))
    }

    /// Pushes local branch `branch` to the repository.
    pub async fn push(&self, repo: &Repo, branch: &str) -> Result<()> {
        if !branch.starts_with("p2p/") {
            bail!("only branches agents' tasks made (p2p/...) are pushed from here");
        }
        let refspec = format!("refs/heads/{branch}:refs/heads/{branch}");
        self.push_refs(&repo.path, &["push", "-q", "origin", &refspec])
            .await
    }

    /// Pushes `commit` to the repository as new branch `branch` (`proofkin/...`), which must
    /// not exist there yet: it overwrites nothing.
    pub(crate) async fn push_new_branch(
        &self,
        repo: &Repo,
        commit: &str,
        branch: &str,
    ) -> Result<()> {
        if !branch.starts_with("proofkin/") {
            bail!("only Proofkin's own branches (proofkin/...) are pushed new from here");
        }
        let lease = format!("--force-with-lease=refs/heads/{branch}:");
        let refspec = format!("{commit}:refs/heads/{branch}");
        let args = ["push", "-q", "--no-verify", &lease, "origin", &refspec];
        self.push_refs(&repo.path, &args).await
    }

    /// Fetches the actual tip of a pull request's base or head branch.
    pub(crate) async fn fetch_pr_branch(&self, repo: &Repo, branch: &str) -> Result<String> {
        let source = format!("refs/heads/{branch}");
        let target = format!("refs/remotes/origin/{branch}");
        let dir = Some(repo.path.as_path());
        self.git(dir, &["check-ref-format", &source]).await?;
        let refspec = format!("+{source}:{target}");
        self.git(dir, &["fetch", "-q", "--no-tags", "origin", &refspec])
            .await?;
        self.git(
            dir,
            &["rev-parse", "--verify", &format!("{target}^{{commit}}")],
        )
        .await
    }

    /// Publishes a commit made on `head`, but only if the remote branch is still at `head`.
    /// With `merge`, the commit is made on `merge`, a merge of the base into `head`, and both
    /// are published. The lease also prevents recreating a branch that was deleted while the
    /// model worked.
    pub(crate) async fn push_pr_commit(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        merge: Option<&str>,
        commit: &str,
    ) -> Result<()> {
        if !crate::pulls::task_branch_ok(branch) {
            bail!("only branches agents' tasks made (p2p/...) are pushed from here");
        }
        let dir = Some(repo.path.as_path());
        let parent = self
            .git(dir, &["rev-parse", &format!("{commit}^1")])
            .await?;
        if let Some(merge) = merge {
            let first = self.git(dir, &["rev-parse", &format!("{merge}^1")]).await?;
            if parent != merge || first != head {
                bail!("the commit doesn't build on the merge of the pull request's head");
            }
        } else if parent != head {
            bail!("the commit doesn't build on the pull request's head");
        }
        let target = format!("refs/heads/{branch}");
        let lease = format!("--force-with-lease={target}:{head}");
        let refspec = format!("{commit}:{target}");
        self.push_refs(
            &repo.path,
            &["push", "-q", "--no-verify", &lease, "origin", &refspec],
        )
        .await
    }

    /// Deletes task branch `branch`: on GitHub first (if it was pushed), then in the
    /// clone, so a failure leaves it listed to try again.
    pub async fn delete_branch(&self, repo: &Repo, branch: &str) -> Result<()> {
        if !branch.starts_with("p2p/") {
            bail!("only branches agents' tasks made (p2p/...) are deleted from here");
        }
        let head = format!("refs/heads/{branch}");
        let dir = Some(repo.path.as_path());
        if !self
            .git(dir, &["ls-remote", "--heads", "origin", &head])
            .await?
            .is_empty()
        {
            self.git(dir, &["push", "-q", "origin", "--delete", &head])
                .await?;
        }
        self.git(dir, &["branch", "-D", branch]).await.map(drop)
    }

    /// Publishes the signed record of `branch`'s head commit, and only that one, to the
    /// repository's notes ref: it is added to a copy of the repository's notes, kept in
    /// a separate local ref, which is then pushed.
    pub async fn push_notes(&self, repo: &Repo, branch: &str) -> Result<()> {
        let dir = Some(repo.path.as_path());
        let notes = format!("refs/notes/{}", crate::worktree::NOTES_REF);
        let published = format!("{notes}-published");
        let head = self
            .git(
                dir,
                &["rev-parse", &format!("refs/heads/{branch}^{{commit}}")],
            )
            .await?;
        let record = self
            .git(dir, &["notes", "--ref", &notes, "list", &head])
            .await
            .with_context(|| format!("{branch}'s head commit has no record"))?;
        if self
            .git(dir, &["ls-remote", "origin", &notes])
            .await?
            .is_empty()
        {
            self.git(dir, &["update-ref", "-d", &published]).await.ok();
        } else {
            self.git(
                dir,
                &["fetch", "-q", "origin", &format!("+{notes}:{published}")],
            )
            .await?;
        }
        self.git(
            dir,
            &[
                "-c",
                "user.name=proofkin",
                "-c",
                "user.email=proofkin@localhost",
                "notes",
                "--ref",
                &published,
                "add",
                "-f",
                "-C",
                &record,
                &head,
            ],
        )
        .await?;
        self.push_refs(
            &repo.path,
            &["push", "-q", "origin", &format!("{published}:{notes}")],
        )
        .await
    }

    /// [`branch_proof`] for a pull request about to be opened: publishes the branch's
    /// record first (best effort) so the proof can say where it is.
    pub async fn pr_proof(
        &self,
        repo: &Repo,
        branch: &str,
        profile: &crate::Profile,
    ) -> Result<Option<Proof>> {
        let pushed = self.push_notes(repo, branch).await.is_ok();
        branch_proof(&repo.path, branch, profile, pushed).await
    }

    pub(crate) async fn collaborator_can_write(&self, slug: &str, login: &str) -> Result<bool> {
        Ok(self.collaborator_permission(slug, login).await?
            == crate::repo_access::RepoPermission::Write)
    }

    /// What GitHub account `login` may do in repository `slug`, as GitHub counts it: as a
    /// collaborator, through a team or through its organization's base permission. An
    /// account GitHub doesn't know, or that can't see the repository, has none.
    pub async fn collaborator_permission(
        &self,
        slug: &str,
        login: &str,
    ) -> Result<crate::repo_access::RepoPermission> {
        use crate::repo_access::RepoPermission;
        if !login_ok(login) {
            return Ok(RepoPermission::None);
        }
        let mut cmd = self.gh_command();
        cmd.args([
            "api",
            "--hostname",
            &self.host,
            &format!("repos/{slug}/collaborators/{login}/permission"),
        ]);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .context("GitHub didn't answer the collaborator permission request")?
            .context("running the GitHub CLI (gh)")?;
        if !out.status.success() {
            let error = String::from_utf8_lossy(&out.stderr);
            if error.contains("(HTTP 404)") {
                return Ok(RepoPermission::None);
            }
            bail!(
                "couldn't check {login}'s repository permission: {}",
                error.trim()
            );
        }
        let answer: serde_json::Value = serde_json::from_slice(&out.stdout)
            .context("reading GitHub's collaborator permission")?;
        let permission = answer["permission"]
            .as_str()
            .context("GitHub didn't report the collaborator's permission")?;
        // GitHub reports the effective base permission, including write for maintain.
        Ok(RepoPermission::from_github(permission))
    }

    /// Asks GitHub account `login` to review pull request `number` of the repository. GitHub
    /// refuses accounts that aren't its collaborators, and the pull request's author; the
    /// error says why, in its words.
    pub async fn request_reviewer(&self, repo: &Repo, number: u64, login: &str) -> Result<()> {
        if !login_ok(login) {
            bail!("{login:?} isn't a GitHub login");
        }
        let mut cmd = Command::new(gh_program());
        cmd.args([
            "api",
            "--method",
            "POST",
            "--hostname",
            &self.host,
            &format!("repos/{}/pulls/{number}/requested_reviewers", repo.slug),
            "--input",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        for var in INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd.env("GH_TOKEN", &self.token)
            .env("GH_HOST", &self.host)
            .env("GH_PROMPT_DISABLED", "1");
        let mut child = cmd.spawn().context("running the GitHub CLI (gh)")?;
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let body = serde_json::json!({ "reviewers": [login] }).to_string();
            stdin
                .write_all(body.as_bytes())
                .await
                .context("sending the request to the GitHub CLI")?;
        }
        let out = child
            .wait_with_output()
            .await
            .context("running the GitHub CLI (gh)")?;
        if out.status.success() {
            return Ok(());
        }
        // GitHub's message, from its JSON answer or the CLI's.
        let said = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).trim().to_owned());
        bail!("{}", reviewer_refusal(&said, &repo.slug))
    }

    pub(crate) async fn pull_request_state(&self, slug: &str, number: u64) -> Result<Reply> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        GhApi::new(self.clone())
            .graphql(
                "query PullRequestState($owner: String!, $name: String!, $number: Int!) {
                    repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                        id state mergeable mergeStateStatus isDraft baseRefName baseRefOid headRefName headRefOid isCrossRepository
                        mergedBy { login }
                        commits(last: 1) { nodes { commit { oid statusCheckRollup { state
                            contexts(first: 10) { nodes {
                                ... on CheckRun { name } ... on StatusContext { context }
                            } }
                        } } } }
                    } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "number": number }),
            )
            .await
    }

    pub(crate) async fn comment_on_pull_request(&self, id: &str, body: &str) -> Result<()> {
        let reply = GhApi::new(self.clone())
            .graphql(
                "mutation PullRequestUpdateComment($id: ID!, $body: String!) { addComment(input: {subjectId: $id, body: $body}) { clientMutationId } }",
                serde_json::json!({ "id": id, "body": body }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        if !data["addComment"].is_object() {
            bail!("GitHub didn't confirm that it added the comment");
        }
        Ok(())
    }

    /// Reads an adopted PR without relying on a connected worker's readiness report.
    pub(crate) async fn check_unattended_pull(
        &self,
        host: &str,
        slug: &str,
        pull: &crate::pulls::retry::PullRef,
        branch: &str,
        signed: &str,
    ) -> Result<UnattendedPull> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        let data = reviews::confirmed(self.pull_request_state(slug, pull.number).await?)?;
        let pr = &data["repository"]["pullRequest"];
        check_plan_pull_branch(pr, branch)?;
        match pr["state"].as_str() {
            Some("MERGED") => return Ok(UnattendedPull::Merged),
            Some("CLOSED") => return Ok(UnattendedPull::Closed),
            Some("OPEN") => {}
            _ => bail!("GitHub didn't report the pull request's state"),
        }
        let head = pr["headRefOid"]
            .as_str()
            .filter(|head| full_commit_id(head))
            .context("GitHub didn't identify the pull request's head")?;
        if pr["mergeable"].as_str() == Some("CONFLICTING") {
            bail!("merge conflicts need to be resolved");
        }
        let checks = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"];
        if matches!(checks.as_str(), Some("FAILURE" | "ERROR")) {
            bail!("failed GitHub checks need to be fixed");
        }
        // An open thread needs a person or worker even when branch protection blocks the PR.
        let id = self.check_plan_review_threads(slug, pr, false).await?;
        if matches!(checks.as_str(), Some("PENDING" | "EXPECTED")) {
            return Ok(UnattendedPull::Waiting(
                "waiting for GitHub checks to finish",
            ));
        }
        if pr["mergeable"].as_str() == Some("UNKNOWN") {
            return Ok(UnattendedPull::Waiting(
                "waiting for GitHub to report mergeability",
            ));
        }
        check_plan_pull_clean(pr)?;
        // Without branch protection GitHub reports a head clean before its CI starts.
        if !crate::pulls::ci_started(pr) {
            return Ok(UnattendedPull::Waiting(
                "waiting for GitHub checks to start",
            ));
        }
        ci::require_passed_checks(&GhApi::new(self.clone()), slug, pull.number, head).await?;
        self.require_pull_ancestry(slug, signed, head).await?;
        let ready = ReadyPullRequest {
            number: pull.number,
            url: pull.url.clone(),
            head: head.to_owned(),
            without_ci: None,
        };
        Ok(UnattendedPull::Ready { id, ready })
    }

    async fn require_pull_ancestry(&self, slug: &str, signed: &str, head: &str) -> Result<()> {
        if !full_commit_id(signed) || !full_commit_id(head) {
            bail!("the signed work or the pull request's head isn't a full commit ID");
        }
        if head == signed {
            return Ok(());
        }
        let mut cmd = self.gh_command();
        cmd.args([
            "api",
            "--hostname",
            &self.host,
            &format!("repos/{slug}/compare/{signed}...{head}?per_page=1"),
        ]);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .context("GitHub didn't answer the commit comparison")?
            .context("running the GitHub CLI (gh)")?;
        if !out.status.success() {
            bail!(
                "GitHub couldn't compare the signed work to the pull request's head: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        let compared: serde_json::Value =
            serde_json::from_slice(&out.stdout).context("reading GitHub's commit comparison")?;
        if compared["merge_base_commit"]["sha"].as_str() != Some(signed) {
            bail!("the branch no longer contains the signed work");
        }
        Ok(())
    }

    /// Whether `head` doesn't contain the current commit of the base branch `base`.
    async fn base_missing(&self, slug: &str, base: &str, head: &str) -> Result<bool> {
        if base.starts_with('-') || base.contains("..") || base.contains(['?', '#', ' ']) {
            bail!("GitHub reported an unexpected base branch name");
        }
        let mut cmd = self.gh_command();
        cmd.args([
            "api",
            "--hostname",
            &self.host,
            &format!("repos/{slug}/compare/{base}...{head}?per_page=1"),
        ]);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .context("GitHub didn't answer the commit comparison")?
            .context("running the GitHub CLI (gh)")?;
        if !out.status.success() {
            bail!(
                "GitHub couldn't compare the pull request's head to its base branch: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        let compared: serde_json::Value =
            serde_json::from_slice(&out.stdout).context("reading GitHub's commit comparison")?;
        let behind = compared["behind_by"]
            .as_u64()
            .context("GitHub's commit comparison didn't say how far behind the head is")?;
        Ok(behind > 0)
    }

    pub(crate) async fn check_review_pull(
        &self,
        slug: &str,
        number: u64,
        branch: &str,
    ) -> Result<ReviewPull> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let data = reviews::confirmed(GhApi::new(self.clone()).graphql(
            "query PullRequestDeclineRevision($owner: String!, $name: String!, $number: Int!) {
                repository(owner: $owner, name: $name) { pullRequest(number: $number) {
                    id state title baseRefOid headRefName headRefOid isCrossRepository
                    commits(last: 1) { nodes { commit {
                        oid status { context(name: \"proofkin\") { state description } }
                    } } }
                } }
            }",
            serde_json::json!({ "owner": owner, "name": name, "number": number }),
        ).await?)?;
        let pr = &data["repository"]["pullRequest"];
        if pr["state"].as_str() != Some("OPEN") {
            bail!("GitHub didn't report the pull request as open");
        }
        check_plan_pull_branch(pr, branch)?;
        let oid = |field: &str| {
            pr[field]
                .as_str()
                .filter(|oid| full_commit_id(oid))
                .map(str::to_owned)
                .with_context(|| format!("GitHub didn't report the pull request's {field}"))
        };
        let head = oid("headRefOid")?;
        let commit = &pr["commits"]["nodes"][0]["commit"];
        let status = &commit["status"]["context"];
        let decline_status = commit["oid"].as_str() == Some(head.as_str())
            && status["state"].as_str() == Some("FAILURE")
            && status["description"]
                .as_str()
                .is_some_and(|description| description.starts_with(reviews::DECLINED_STATUS));
        Ok(ReviewPull {
            id: pr["id"]
                .as_str()
                .context("GitHub didn't identify the pull request")?
                .to_owned(),
            title: pr["title"]
                .as_str()
                .context("GitHub didn't report the pull request's title")?
                .to_owned(),
            head,
            base: oid("baseRefOid")?,
            decline_status,
        })
    }

    pub(crate) async fn pull_request_diff(&self, slug: &str, number: u64) -> Result<String> {
        let mut cmd = self.gh_command();
        cmd.args([
            "api",
            "--hostname",
            &self.host,
            "--header",
            "Accept: application/vnd.github.diff",
            &format!("repos/{slug}/pulls/{number}"),
        ]);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
            .await
            .context("GitHub didn't answer the pull request diff request")?
            .context("running the GitHub CLI (gh)")?;
        if !out.status.success() {
            bail!(
                "GitHub couldn't provide the pull request diff: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Checks the pull request the folder's agent reported `ready` before the boss merges it,
    /// and returns its ID. It passes only once CI ran on the ready head and passed. Older
    /// agents report a head ready as soon as GitHub calls it clean, even before its CI
    /// starts, so this asks GitHub again every `wait.every`, for up to `wait.up_to`, while
    /// the checks haven't started or finished. When `strict` (the merge queue), a head that
    /// doesn't contain its base branch's current commit is reported behind: its CI didn't
    /// test what merging it would make. When `ready` carries the signed record of the checks
    /// its agent ran on the head without CI (which the caller verified), the head passes
    /// without CI too, as long as no CI started on it and the repository has no CI workflow
    /// (#1153).
    pub(crate) async fn check_plan_merge(
        &self,
        host: &str,
        slug: &str,
        branch: &str,
        ready: &ReadyPullRequest,
        wait: ChecksWait,
        strict: bool,
    ) -> Result<PlanMergeCheck> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        // Never use a peer's URL as a command target: check it against the step's folder.
        let url = format!("https://{host}/{slug}/pull/{}", ready.number);
        if ready.number == 0 || !ready.url.eq_ignore_ascii_case(&url) {
            bail!("the ready pull request isn't in the folder's linked repository");
        }
        if !full_commit_id(&ready.head) {
            bail!("the folder's agent didn't report a full head commit ID");
        }
        let api = GhApi::new(self.clone());
        let short = &ready.head[..7];
        let deadline = tokio::time::Instant::now() + wait.up_to;
        loop {
            let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)?;
            let pr = &data["repository"]["pullRequest"];
            if pr["state"].as_str() != Some("OPEN") {
                bail!("GitHub didn't report the pull request as open");
            }
            if pr["headRefOid"].as_str() != Some(ready.head.as_str()) {
                bail!("the pull request's head changed on GitHub");
            }
            check_plan_pull_branch(pr, branch)?;
            // Waiting for CI won't resolve a conflict or mark a draft ready for review.
            if pr["mergeable"].as_str() == Some("CONFLICTING")
                || pr["isDraft"].as_bool() != Some(false)
            {
                bail!("GitHub didn't report the pull request as clean and mergeable");
            }
            let verdict = ci::ready_checks(&api, slug, ready.number, &ready.head).await?;
            if let ChecksVerdict::Failed(name) = &verdict {
                bail!("not all GitHub checks passed: `{name}` failed on `{short}`");
            }
            // The pull request's state may predate checks that finished since it was read.
            let rollup = &pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"];
            let pending = verdict == ChecksVerdict::Pending
                || matches!(rollup.as_str(), Some("PENDING" | "EXPECTED"));
            // GitHub may still be working out whether the pull request can be merged.
            let unknown = pr["mergeable"].as_str() == Some("UNKNOWN")
                || pr["mergeStateStatus"].as_str() == Some("UNKNOWN");
            let settled = !pending && !unknown;
            let without_ci = settled
                && verdict == ChecksVerdict::NotStarted
                && ready.without_ci.is_some()
                && self.workflow_files(slug).await?.is_empty();
            if settled && (verdict == ChecksVerdict::Passed || without_ci) {
                check_plan_pull_clean(pr)?;
                let id = self.check_plan_review_threads(slug, pr, true).await?;
                if strict {
                    let base = pr["baseRefName"]
                        .as_str()
                        .filter(|base| !base.is_empty())
                        .context("GitHub didn't report the pull request's base branch")?;
                    if self.base_missing(slug, base, &ready.head).await? {
                        return Ok(PlanMergeCheck::Behind {
                            base: base.to_owned(),
                        });
                    }
                }
                if without_ci {
                    return Ok(PlanMergeCheck::WithoutCi(id));
                }
                return Ok(PlanMergeCheck::Ready(id));
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                let waited = crate::pulls::duration_words(wait.up_to);
                if verdict == ChecksVerdict::NotStarted {
                    bail!("no GitHub checks started on `{short}` in {waited}");
                }
                if pending {
                    bail!("GitHub checks on `{short}` didn't finish in {waited}");
                }
                bail!("GitHub didn't report the pull request as clean and mergeable in {waited}");
            }
            // Less often while the token's rate limit runs low (#1212).
            let every = rate_limit::pace(&self.host, &self.user, wait.every);
            tokio::time::sleep(every.min(deadline.saturating_duration_since(now))).await;
        }
    }

    async fn check_plan_review_threads(
        &self,
        slug: &str,
        pr: &serde_json::Value,
        writer_only: bool,
    ) -> Result<String> {
        let id = pr["id"]
            .as_str()
            .context("GitHub didn't identify the pull request")?;
        if reviews::has_open_thread(self, slug, id, writer_only).await? {
            if writer_only {
                bail!("a review thread from someone with write access is unresolved");
            }
            bail!("an open review thread needs to be resolved");
        }
        Ok(id.to_owned())
    }

    /// Whether the pull request `ready` names was merged (#1132): `Some(true)` by this
    /// account at the ready head (a merge whose answer was lost), `Some(false)` otherwise,
    /// and `None` while it isn't merged.
    pub(crate) async fn plan_pull_merged(
        &self,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<Option<bool>> {
        let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)?;
        let pr = &data["repository"]["pullRequest"];
        if pr["state"].as_str() != Some("MERGED") {
            return Ok(None);
        }
        let by_boss = pr["headRefOid"].as_str() == Some(ready.head.as_str())
            && pr["mergedBy"]["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(&self.user));
        Ok(Some(by_boss))
    }

    /// Merges the base branch into the branch of the pull request `ready` names through
    /// GitHub's update-branch API, as the boss, with a merge commit as the step's agent would
    /// make, and only while its head is still the ready head (#1164). Any refusal other than
    /// a conflict or a moved head fails with GitHub's message.
    pub(crate) async fn update_plan_pull_branch(
        &self,
        host: &str,
        slug: &str,
        ready: &ReadyPullRequest,
    ) -> Result<BranchUpdate> {
        if !self.host.eq_ignore_ascii_case(host) {
            bail!("the boss isn't signed in to GitHub on {host}");
        }
        let url = format!("https://{host}/{slug}/pull/{}", ready.number);
        if ready.number == 0 || !ready.url.eq_ignore_ascii_case(&url) {
            bail!("the ready pull request isn't in the folder's linked repository");
        }
        if !full_commit_id(&ready.head) {
            bail!("the folder's agent didn't report a full head commit ID");
        }
        let endpoint = format!("repos/{slug}/pulls/{}/update-branch", ready.number);
        let body = serde_json::json!({ "expected_head_sha": ready.head });
        match GhApi::new(self.clone())
            .rest("PUT", &endpoint, Some(&body))
            .await
        {
            Ok(_) => Ok(BranchUpdate::Updated),
            Err(error) => {
                let said = format!("{error:#}").to_ascii_lowercase();
                if said.contains("merge conflict") {
                    Ok(BranchUpdate::Conflict)
                } else if said.contains("expected head sha") {
                    Ok(BranchUpdate::HeadMoved)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Asks GitHub to merge the pull request at its ready head, as the boss. A refusal, or
    /// no answer, is a [`MergeRefusal`].
    pub(crate) async fn merge_plan_pull(
        &self,
        slug: &str,
        id: &str,
        ready: &ReadyPullRequest,
    ) -> Result<()> {
        let mut cmd = self.gh_command();
        cmd.args([
            "pr",
            "merge",
            &ready.number.to_string(),
            "--repo",
            &format!("{}/{slug}", self.host),
            "--merge",
            "--match-head-commit",
            &ready.head,
        ]);
        let Ok(out) = tokio::time::timeout(Duration::from_secs(60), cmd.output()).await else {
            return Err(MergeRefusal::new(MERGE_NO_ANSWER).into());
        };
        let out = out.context("running the GitHub CLI (gh) to merge the pull request")?;
        if !out.status.success() {
            return Err(MergeRefusal::new(String::from_utf8_lossy(&out.stderr).trim()).into());
        }
        // A successful CLI exit can also mean the PR was already merged or was queued.
        let data = reviews::confirmed(self.pull_request_state(slug, ready.number).await?)
            .context("GitHub didn't confirm the merge")?;
        let pr = &data["repository"]["pullRequest"];
        if pr["id"].as_str() != Some(id)
            || pr["state"].as_str() != Some("MERGED")
            || !pr["mergedBy"]["login"]
                .as_str()
                .is_some_and(|login| login.eq_ignore_ascii_case(&self.user))
        {
            bail!("GitHub didn't confirm that the boss merged the pull request");
        }
        Ok(())
    }

    /// The base branch of pull request `number` (#1174).
    pub(crate) async fn plan_pull_base(&self, slug: &str, number: u64) -> Result<String> {
        let data = reviews::confirmed(self.pull_request_state(slug, number).await?)?;
        let base = data["repository"]["pullRequest"]["baseRefName"]
            .as_str()
            .filter(|base| safe_branch(base))
            .context("GitHub didn't report the pull request's base branch")?;
        Ok(base.to_owned())
    }

    /// The commit at the head of `branch`.
    pub(crate) async fn branch_head(&self, slug: &str, branch: &str) -> Result<String> {
        if !safe_branch(branch) {
            bail!("unexpected branch name {branch:?}");
        }
        let endpoint = format!("repos/{slug}/git/ref/heads/{branch}");
        let answer = GhApi::new(self.clone())
            .rest("GET", &endpoint, None)
            .await?;
        answer["object"]["sha"]
            .as_str()
            .filter(|sha| full_commit_id(sha))
            .map(str::to_owned)
            .with_context(|| format!("GitHub didn't report the head commit of {branch}"))
    }

    /// Builds the batch branch `branch` (#1174): from `base` at `base_head`, with each of
    /// `heads` (pull request numbers and heads, in order) merged in with a merge commit, as
    /// GitHub merges a pull request. A branch of that name left from before goes first.
    pub(crate) async fn build_batch(
        &self,
        slug: &str,
        branch: &str,
        base_head: &str,
        heads: &[(u64, &str)],
    ) -> Result<BatchBuild> {
        if !branch.starts_with(crate::plan::merge_queue::BATCH_BRANCHES) || !safe_branch(branch) {
            bail!("unexpected batch branch name {branch:?}");
        }
        let api = GhApi::new(self.clone());
        self.delete_batch_branch(slug, branch).await?;
        let body = serde_json::json!({ "ref": format!("refs/heads/{branch}"), "sha": base_head });
        api.rest("POST", &format!("repos/{slug}/git/refs"), Some(&body))
            .await
            .context("creating the batch branch")?;
        for (index, (number, head)) in heads.iter().enumerate() {
            let body = serde_json::json!({
                "base": branch,
                "head": head,
                "commit_message": format!("Merge pull request #{number} into {branch}"),
            });
            // 201 with the merge commit, or 204 when the head is in the branch already.
            if let Err(error) = api
                .rest("POST", &format!("repos/{slug}/merges"), Some(&body))
                .await
            {
                if format!("{error:#}")
                    .to_ascii_lowercase()
                    .contains("conflict")
                {
                    return Ok(BatchBuild::Conflict(index));
                }
                return Err(error.context(format!("merging #{number} into the batch branch")));
            }
        }
        Ok(BatchBuild::Built(self.branch_head(slug, branch).await?))
    }

    /// Deletes batch branch `branch` on GitHub, if it is there.
    pub(crate) async fn delete_batch_branch(&self, slug: &str, branch: &str) -> Result<()> {
        if !branch.starts_with(crate::plan::merge_queue::BATCH_BRANCHES) || !safe_branch(branch) {
            bail!("unexpected batch branch name {branch:?}");
        }
        let endpoint = format!("repos/{slug}/git/refs/heads/{branch}");
        match GhApi::new(self.clone())
            .rest("DELETE", &endpoint, None)
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                let said = format!("{error:#}").to_ascii_lowercase();
                if said.contains("reference does not exist") || said.contains("not found") {
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    }

    /// What CI says about commit `oid` (a batch branch's head, #1174).
    pub(crate) async fn commit_checks(&self, slug: &str, oid: &str) -> Result<ChecksVerdict> {
        let (owner, name) = slug
            .split_once('/')
            .context("expected a GitHub owner/repo")?;
        let reply = GhApi::new(self.clone())
            .graphql(
                "query BatchChecks($owner: String!, $name: String!, $oid: GitObjectID!) {
                    repository(owner: $owner, name: $name) { object(oid: $oid) { ... on Commit {
                        statusCheckRollup { state contexts(first: 100) { nodes {
                            ... on CheckRun { name conclusion }
                            ... on StatusContext { context state }
                        } } }
                    } } }
                }",
                serde_json::json!({ "owner": owner, "name": name, "oid": oid }),
            )
            .await?;
        let data = reviews::confirmed(reply)?;
        let rollup = &data["repository"]["object"]["statusCheckRollup"];
        Ok(match rollup["state"].as_str() {
            None => ChecksVerdict::NotStarted,
            Some("SUCCESS") => ChecksVerdict::Passed,
            Some("FAILURE" | "ERROR") => {
                let failed = rollup["contexts"]["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|node| {
                        matches!(
                            node["conclusion"].as_str().or(node["state"].as_str()),
                            Some(
                                "FAILURE"
                                    | "ERROR"
                                    | "CANCELLED"
                                    | "TIMED_OUT"
                                    | "ACTION_REQUIRED"
                                    | "STARTUP_FAILURE"
                            )
                        )
                    })
                    .and_then(|node| node["name"].as_str().or(node["context"].as_str()));
                ChecksVerdict::Failed(failed.unwrap_or("a check").to_owned())
            }
            Some(_) => ChecksVerdict::Pending,
        })
    }

    /// The paths of the repository's GitHub Actions workflows on its default branch
    /// (`.github/workflows/*.yml` and `*.yaml`); `None` when it has no workflows folder.
    async fn workflow_listing(&self, slug: &str) -> Result<Option<Vec<String>>> {
        let api = GhApi::new(self.clone());
        let listing = match api
            .rest(
                "GET",
                &format!("repos/{slug}/contents/{WORKFLOWS_DIR}"),
                None,
            )
            .await
        {
            Ok(listing) => listing,
            Err(error)
                if format!("{error:#}")
                    .to_ascii_lowercase()
                    .contains("not found") =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error.context("listing the repository's workflows")),
        };
        let mut paths = Vec::new();
        for file in listing.as_array().into_iter().flatten() {
            let (Some(path), Some(name)) = (file["path"].as_str(), file["name"].as_str()) else {
                continue;
            };
            if file["type"].as_str() == Some("file")
                && (name.ends_with(".yml") || name.ends_with(".yaml"))
            {
                paths.push(path.to_owned());
            }
        }
        Ok(Some(paths))
    }

    /// The paths of the repository's GitHub Actions workflows on its default branch: none
    /// when it has no CI workflow (#1153).
    pub(crate) async fn workflow_files(&self, slug: &str) -> Result<Vec<String>> {
        Ok(self.workflow_listing(slug).await?.unwrap_or_default())
    }

    /// Why CI doesn't run on the repository's batch branches (`proofkin/queue/**`, #1174),
    /// and what to add, as its GitHub Actions workflows on the default branch say; `None`
    /// when a workflow runs on pushes to them.
    pub(crate) async fn batch_trigger_missing(&self, slug: &str) -> Result<Option<String>> {
        let Some(paths) = self.workflow_listing(slug).await? else {
            return Ok(Some(format!(
                "the repository has no GitHub Actions workflows in {WORKFLOWS_DIR} to run CI on \
                 batch branches"
            )));
        };
        let api = GhApi::new(self.clone());
        let mut workflows = Vec::new();
        for path in paths {
            let answer = api
                .rest("GET", &format!("repos/{slug}/contents/{path}"), None)
                .await
                .with_context(|| format!("reading {path}"))?;
            let encoded: String = answer["content"]
                .as_str()
                .unwrap_or_default()
                .split_whitespace()
                .collect();
            let text = data_encoding::BASE64
                .decode(encoded.as_bytes())
                .with_context(|| format!("decoding {path}"))?;
            workflows.push((path, String::from_utf8_lossy(&text).into_owned()));
        }
        Ok(batch_trigger_missing(&workflows))
    }

    /// Opens a pull request from `head` into the repository's branch; returns its URL.
    pub async fn create_pr(
        &self,
        repo: &Repo,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<String> {
        self.create_pr_with_draft(repo, head, title, body, false)
            .await
    }

    pub(crate) async fn create_pr_with_draft(
        &self,
        repo: &Repo,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String> {
        let mut cmd = Command::new(gh_program());
        cmd.args([
            "pr",
            "create",
            "--repo",
            &format!("{}/{}", repo.host, repo.slug),
            "--base",
            &repo.branch,
            "--head",
            head,
            "--title",
            title,
            "--body-file",
            "-",
        ])
        // A multiline body can't be passed as an argument to a Windows batch launcher.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        if draft {
            cmd.arg("--draft");
        }
        for var in INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd.env("GH_TOKEN", &self.token)
            .env("GH_HOST", &self.host)
            .env("GH_PROMPT_DISABLED", "1");
        let mut child = cmd
            .spawn()
            .context("running the GitHub CLI (gh) to open the pull request")?;
        let stdin = child
            .stdin
            .take()
            .context("opening a pipe to the GitHub CLI")?;
        let send = async move {
            use tokio::io::AsyncWriteExt;
            let mut pipe = stdin;
            pipe.write_all(body.as_bytes()).await
        };
        let (sent, out) = tokio::join!(send, child.wait_with_output());
        let out = out.context("running the GitHub CLI (gh) to open the pull request")?;
        if !out.status.success() {
            bail!(
                "opening the pull request failed: {}",
                crate::github_policy::in_words(String::from_utf8_lossy(&out.stderr).trim())
            );
        }
        sent.context("sending the pull request's description to the GitHub CLI")?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text
            .lines()
            .rev()
            .find(|l| l.starts_with("https://"))
            .unwrap_or(text.trim())
            .to_owned())
    }
}

/// A branch an agent's task committed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskBranch {
    pub name: String,
    pub unix: u64,
    pub subject: String,
    /// The issues its commit is for (its `Refs:` trailers, see [`crate::tracker`]): a
    /// pull request from it closes them.
    pub issues: Vec<String>,
}

/// A pull request from a task branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchPr {
    pub number: u64,
    /// `OPEN`, `MERGED` or `CLOSED`.
    pub state: String,
    pub url: String,
    /// Its head commit.
    #[serde(skip)]
    pub head: String,
    /// It has the branch as it is: the branch has no commits since.
    pub current: bool,
}

/// Where a task branch's work is (see [`branch_states`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BranchState {
    /// The newest pull request from it, if there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<BranchPr>,
    /// Its commit is on the repository's branch already (merged some other way).
    pub in_base: bool,
    /// It is for issues of the repository (its `Refs:`), and all of them are closed.
    pub issues_closed: bool,
    /// Its commits that aren't on the repository's branch.
    pub ahead: u32,
    /// What a pull request from it would change: files, and lines added and removed.
    pub files: u32,
    pub added: u64,
    pub removed: u64,
    /// The repository's branch has the same content in every file it changes: its work
    /// is there, merged some other way (squashed or cherry-picked).
    pub same_as_base: bool,
    /// Deleting it loses nothing: its work is on the repository's branch, or a pull
    /// request merged it as it is.
    pub safe_to_delete: bool,
    /// Pull requests from other branches that closed its issues: they may have its work,
    /// done again (by a step that applied it, say), to compare before deleting it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub closed_by: Vec<ClosingPr>,
    /// Its head commit.
    #[serde(skip)]
    pub head: String,
}

/// A pull request from another branch that closed one of a task branch's issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosingPr {
    pub number: u64,
    pub url: String,
    /// The branch it was from.
    pub branch: String,
}

/// The most issues one [`branch_states`] query asks about.
const MAX_BRANCH_ISSUES: usize = 50;

/// Where the work of each of `branches` (of `repo`) is: the newest of the repository's
/// last 100 pull requests from it (and whether it has the branch as it is), whether its
/// commit or its changes are on the repository's branch, what a pull request from it
/// would change, whether the issues it is for are closed (and by which pull requests
/// from other branches), and so whether deleting it loses anything. One GraphQL query
/// for all of them.
pub async fn branch_states(
    api: &dyn crate::tracker::Api,
    repo: &Repo,
    branches: &[TaskBranch],
) -> Result<std::collections::BTreeMap<String, BranchState>> {
    let (owner, name) = repo
        .slug
        .split_once('/')
        .with_context(|| format!("{} isn't owner/name", repo.slug))?;
    // The issues of this repository its branches are for, by number.
    let own = |r: &str| {
        let (slug, n) = r.split_once('#')?;
        slug.eq_ignore_ascii_case(&repo.slug)
            .then(|| n.parse::<u64>().ok())
            .flatten()
    };
    let numbers: std::collections::BTreeSet<u64> = branches
        .iter()
        .flat_map(|b| b.issues.iter().filter_map(|r| own(r)))
        .take(MAX_BRANCH_ISSUES)
        .collect();
    let mut fields = String::from(
        "pullRequests(first: 100, orderBy: {field: UPDATED_AT, direction: DESC}) { nodes { number state url headRefName headRefOid } }",
    );
    for n in &numbers {
        fields += &format!(
            " i{n}: issueOrPullRequest(number: {n}) {{ ... on Issue {{ state timelineItems(itemTypes: [CLOSED_EVENT], last: 1) {{ nodes {{ ... on ClosedEvent {{ closer {{ ... on PullRequest {{ number url headRefName }} }} }} }} }} }} ... on PullRequest {{ state }} }}"
        );
    }
    let query = format!(
        "query BranchStates($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {fields} }} }}"
    );
    let reply = api
        .graphql(&query, serde_json::json!({ "owner": owner, "name": name }))
        .await?;
    let data = &reply.data["repository"];
    if data.is_null() {
        bail!(
            "{}",
            reply
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| format!("GitHub has no repository {}", repo.slug))
        );
    }
    let prs = data["pullRequests"]["nodes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let closed = |n: u64| {
        data[format!("i{n}")]["state"]
            .as_str()
            .is_some_and(|s| s != "OPEN")
    };
    // The pull request that closed issue `n`, if one did.
    let closer = |n: u64| {
        let pr = data[format!("i{n}")]
            .pointer("/timelineItems/nodes/0/closer")
            .filter(|c| c.get("number").is_some())?;
        Some(ClosingPr {
            number: pr["number"].as_u64()?,
            url: pr["url"].as_str()?.to_owned(),
            branch: pr["headRefName"].as_str().unwrap_or_default().to_owned(),
        })
    };
    let mut states = std::collections::BTreeMap::new();
    // What git says about each branch, a few at a time.
    let base = base_ref(repo).await;
    let names: Vec<String> = branches.iter().map(|b| b.name.clone()).collect();
    let local: Vec<BranchState> = {
        use futures_util::StreamExt;
        futures_util::stream::iter(names)
            .map(|name| {
                let base = base.clone();
                async move { local_state(repo, base.as_deref(), &name).await }
            })
            .buffered(8)
            .collect()
            .await
    };
    for (branch, local) in branches.iter().zip(local) {
        let mut pull_request = prs
            .iter()
            .find(|p| p["headRefName"].as_str() == Some(branch.name.as_str()))
            .and_then(|p| {
                Some(BranchPr {
                    number: p["number"].as_u64()?,
                    state: p["state"].as_str()?.to_owned(),
                    url: p["url"].as_str()?.to_owned(),
                    head: p["headRefOid"].as_str().unwrap_or_default().to_owned(),
                    current: false,
                })
            });
        if let Some(pr) = pull_request.as_mut() {
            // Its head is the branch's, or comes after it (pushed from elsewhere).
            pr.current = !local.head.is_empty()
                && !pr.head.is_empty()
                && (pr.head == local.head
                    || local_git(
                        &repo.path,
                        &["merge-base", "--is-ancestor", &local.head, &pr.head],
                    )
                    .await
                    .is_ok_and(|(ok, _)| ok));
        }
        let refs: Vec<Option<u64>> = branch.issues.iter().map(|r| own(r)).collect();
        let issues_closed = !refs.is_empty()
            && refs
                .iter()
                .all(|n| n.is_some_and(|n| numbers.contains(&n) && closed(n)));
        let merged = pull_request
            .as_ref()
            .is_some_and(|p| p.state == "MERGED" && p.current);
        let mut closed_by: Vec<ClosingPr> = Vec::new();
        for c in refs.iter().flatten().filter_map(|n| closer(*n)) {
            if c.branch != branch.name && !closed_by.iter().any(|b| b.number == c.number) {
                closed_by.push(c);
            }
        }
        states.insert(
            branch.name.clone(),
            BranchState {
                pull_request,
                issues_closed,
                safe_to_delete: local.in_base || local.same_as_base || merged,
                closed_by,
                ..local
            },
        );
    }
    Ok(states)
}

/// The ref of the repository's branch in the clone: as last fetched, else its own.
async fn base_ref(repo: &Repo) -> Option<String> {
    for base in [
        format!("refs/remotes/origin/{}", repo.branch),
        format!("refs/heads/{}", repo.branch),
    ] {
        if local_git(&repo.path, &["rev-parse", "--verify", "--quiet", &base])
            .await
            .is_ok_and(|(ok, _)| ok)
        {
            return Some(base);
        }
    }
    None
}

/// Runs git in `dir` (local operations only: no credentials); its success and output.
async fn local_git(dir: &Path, args: &[&str]) -> Result<(bool, String)> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=off"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("running git")?;
    Ok((
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

pub(crate) struct ReviewPull {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) head: String,
    pub(crate) base: String,
    pub(crate) decline_status: bool,
}

impl ReviewPull {
    pub(crate) fn same_revision(&self, other: &Self) -> bool {
        self.id == other.id
            && self.head == other.head
            && self.base == other.base
            && self.title == other.title
    }
}

pub(crate) enum UnattendedPull {
    Ready { id: String, ready: ReadyPullRequest },
    Waiting(&'static str),
    Merged,
    Closed,
}

/// What the boss's check of a ready pull request found.
pub(crate) enum PlanMergeCheck {
    /// Its CI passed: the pull request's ID, to merge it.
    Ready(String),
    /// Its repository has no CI, and the checks its folder's agent ran and signed passed
    /// (#1153): the pull request's ID, to merge it.
    WithoutCi(String),
    /// Its CI passed, but the head doesn't contain the base branch's current commit.
    Behind { base: String },
}

/// What GitHub did when the boss asked it to merge a pull request's base branch into its
/// branch (see [`GithubCredentials::update_plan_pull_branch`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BranchUpdate {
    /// It merges the base in, with a merge commit.
    Updated,
    /// The base conflicts with the branch: the step's conflict round resolves it.
    Conflict,
    /// The branch's head isn't the ready head any more: someone else changed it.
    HeadMoved,
}

/// What building a batch branch did (see [`GithubCredentials::build_batch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BatchBuild {
    /// The branch's head.
    Built(String),
    /// The pull request at this index conflicts with the base and those merged in before it.
    Conflict(usize),
}

/// A batch branch, to read workflow push filters for (see [`batch_trigger_missing`]).
const BATCH_BRANCH_SAMPLE: &str = "proofkin/queue/1";

/// Why none of the GitHub Actions `workflows` (paths and YAML) runs on pushes to batch
/// branches (`proofkin/queue/**`), and what to add; `None` when one does. It reads each
/// workflow's `on:` as workflows are usually written: a `push` trigger without branch
/// filters, or with `branches` or `branches-ignore` filters (`*`, `**` and `!` as GitHub
/// reads them) that let a batch branch through.
pub(crate) fn batch_trigger_missing(workflows: &[(String, String)]) -> Option<String> {
    const PATTERN: &str = "proofkin/queue/**";
    let mut filtered = None;
    for (path, text) in workflows {
        match push_runs_on(text, BATCH_BRANCH_SAMPLE) {
            Some(true) => return None,
            Some(false) => {
                filtered.get_or_insert(path);
            }
            None => {}
        }
    }
    let ci = workflows
        .iter()
        .find(|(_, text)| text.contains("pull_request"))
        .or(workflows.first());
    Some(match (filtered, ci) {
        (Some(path), _) => format!(
            "CI doesn't run on batch branches: add '{PATTERN}' to the push branches of {path}"
        ),
        (None, Some((path, _))) => format!(
            "CI doesn't run on batch branches: add a push trigger for them to {path} (on: push: \
             branches: ['{PATTERN}'])"
        ),
        (None, None) => {
            "the repository has no GitHub Actions workflows to run CI on batch branches".to_owned()
        }
    })
}

/// Whether a push to `branch` runs the workflow `text`: `None` when it has no push trigger.
fn push_runs_on(text: &str, branch: &str) -> Option<bool> {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .map(yaml_without_comment)
        .filter(|line| !line.trim().is_empty())
        .map(|line| (line.len() - line.trim_start().len(), line.trim()))
        .collect();
    // YAML 1.1 readers take a bare `on` for `true`.
    let start = lines.iter().position(|(indent, line)| {
        *indent == 0 && yaml_key(line).is_some_and(|(key, _)| matches!(key, "on" | "true"))
    })?;
    let (_, value) = yaml_key(lines[start].1)?;
    if value.starts_with('{') {
        return value.contains("push").then_some(true);
    }
    if !value.is_empty() {
        return yaml_items(value).contains(&"push").then_some(true);
    }
    let events = yaml_children(&lines, start);
    let level = events.first()?.0;
    if events[0].1.starts_with('-') {
        let mut items = events.iter().filter_map(|(_, line)| line.strip_prefix('-'));
        return items
            .any(|item| yaml_unquote(item.trim()) == "push")
            .then_some(true);
    }
    let push = events.iter().position(|(indent, line)| {
        *indent == level && yaml_key(line).is_some_and(|(key, _)| key == "push")
    })?;
    let (_, value) = yaml_key(events[push].1)?;
    if !value.is_empty() && !matches!(value, "~" | "null" | "{}") {
        return Some(true);
    }
    let filters = yaml_children(events, push);
    let list = |name| yaml_list(filters, name);
    Some(match (list("branches"), list("branches-ignore")) {
        (Some(patterns), _) => {
            let mut runs = false;
            for pattern in patterns {
                match pattern.strip_prefix('!') {
                    Some(negated) if branch_filter_matches(negated, branch) => runs = false,
                    None if branch_filter_matches(pattern, branch) => runs = true,
                    _ => {}
                }
            }
            runs
        }
        (None, Some(ignored)) => !ignored.iter().any(|p| branch_filter_matches(p, branch)),
        // Only tag filters: pushes to branches don't run it.
        (None, None) => list("tags").is_none() && list("tags-ignore").is_none(),
    })
}

/// Whether a workflow's branch filter `pattern` matches `branch`: `*` matches anything but
/// `/`, `**` anything, and `?`, `+` and `[...]` work as in a regular expression.
fn branch_filter_matches(pattern: &str, branch: &str) -> bool {
    let mut expression = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' if chars.peek() == Some(&'*') => {
                chars.next();
                expression.push_str(".*");
            }
            '*' => expression.push_str("[^/]*"),
            '?' | '+' | '[' | ']' | '-' => expression.push(c),
            c => expression.push_str(&regex::escape(&c.to_string())),
        }
    }
    expression.push('$');
    regex::Regex::new(&expression).is_ok_and(|re| re.is_match(branch))
}

/// A YAML line without its comment.
fn yaml_without_comment(line: &str) -> &str {
    let mut quote = None;
    let mut after_space = true;
    for (at, c) in line.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '#') if after_space => return line[..at].trim_end(),
            _ => {}
        }
        after_space = c.is_whitespace();
    }
    line.trim_end()
}

/// A YAML mapping line's key and inline value: `push:` gives `("push", "")`.
fn yaml_key(line: &str) -> Option<(&str, &str)> {
    if line.starts_with('-') {
        return None;
    }
    let (key, value) = line.split_once(':')?;
    if !(value.is_empty() || value.starts_with(' ')) {
        return None;
    }
    Some((yaml_unquote(key.trim()), value.trim()))
}

fn yaml_unquote(text: &str) -> &str {
    text.strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .or_else(|| text.strip_prefix('"').and_then(|t| t.strip_suffix('"')))
        .unwrap_or(text)
}

/// The items of a flow sequence (`[push, 'pull_request']`), or a single scalar.
fn yaml_items(value: &str) -> Vec<&str> {
    match value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        Some(inner) => inner
            .split(',')
            .map(|item| yaml_unquote(item.trim()))
            .filter(|item| !item.is_empty())
            .collect(),
        None => vec![yaml_unquote(value)],
    }
}

/// The items of the list `name` among a mapping's `lines`, inline or one per line.
fn yaml_list<'a>(lines: &[(usize, &'a str)], name: &str) -> Option<Vec<&'a str>> {
    let level = lines.first()?.0;
    let at = lines.iter().position(|(indent, line)| {
        *indent == level && yaml_key(line).is_some_and(|(key, _)| key == name)
    })?;
    let (_, value) = yaml_key(lines[at].1)?;
    if !value.is_empty() {
        return Some(yaml_items(value));
    }
    let items = yaml_children(lines, at)
        .iter()
        .filter_map(|(_, line)| line.strip_prefix('-'))
        .map(|item| yaml_unquote(item.trim()))
        .collect();
    Some(items)
}

/// The lines under `lines[at]`: indented deeper, or list items at its indent.
fn yaml_children<'a, 'b>(lines: &'b [(usize, &'a str)], at: usize) -> &'b [(usize, &'a str)] {
    let indent = lines[at].0;
    let rest = &lines[at + 1..];
    let end = rest
        .iter()
        .position(|(i, line)| *i < indent || (*i == indent && !line.starts_with('-')))
        .unwrap_or(rest.len());
    &rest[..end]
}

/// What [`GithubCredentials::merge_plan_pull`] says when GitHub didn't answer in time.
const MERGE_NO_ANSWER: &str = "GitHub didn't answer the merge request in 60 seconds";

/// GitHub refused the boss's merge request, or didn't answer it (#1132): what it said.
#[derive(Debug)]
pub(crate) struct MergeRefusal {
    pub(crate) said: String,
}

impl MergeRefusal {
    pub(crate) fn new(said: impl Into<String>) -> Self {
        Self {
            said: crate::github_policy::in_words(&said.into()),
        }
    }

    /// Why GitHub refused, in a few words, when the refusal passes and the same merge may
    /// work moments later: the base branch moved while GitHub was merging, a server error
    /// or no answer, a secondary rate limit, or mergeability GitHub was still computing.
    /// `None` when it doesn't pass: a required review or check, a merge method the
    /// repository doesn't allow, a conflict, a head that moved, or anything else.
    pub(crate) fn passes(&self) -> Option<&'static str> {
        let said = self.said.to_ascii_lowercase();
        if crate::github_policy::Refusal::of(&self.said).is_some() {
            return None;
        }
        if said.contains("base branch was modified") {
            return Some("base branch was modified");
        }
        const STAYS: [&str; 13] = [
            "required",
            "approving review",
            "changes requested",
            "merge method",
            "not allowed",
            "prohibit",
            "conflict",
            "cleanly",
            "head branch was modified",
            "head was modified",
            "permission",
            "write access",
            "draft",
        ];
        if STAYS.iter().any(|stays| said.contains(stays)) {
            return None;
        }
        let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
        if has(&["secondary rate limit", "submitted too quickly"]) {
            Some("a secondary rate limit")
        } else if has(&["http 5", "server error", "something went wrong"]) {
            Some("a GitHub server error")
        } else if has(&["didn't answer", "timed out", "timeout"]) {
            Some("no answer in time")
        } else if has(&["not mergeable", "mergeability"]) {
            Some("GitHub was still checking whether it can be merged")
        } else {
            None
        }
    }
}

impl std::fmt::Display for MergeRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.said == MERGE_NO_ANSWER {
            return f.write_str(&self.said);
        }
        write!(f, "GitHub refused to merge the pull request: {}", self.said)
    }
}

impl std::error::Error for MergeRefusal {}

fn full_commit_id(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether `branch` is a plain branch name, safe in a REST path.
fn safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with(['-', '/'])
        && !branch.ends_with('/')
        && !branch.contains("..")
        && !branch.contains(['?', '#', ' ', '\\', '%', '~', '^', ':', '*', '['])
}

fn check_plan_pull_branch(pr: &serde_json::Value, branch: &str) -> Result<()> {
    if pr["headRefName"].as_str() != Some(branch)
        || pr["isCrossRepository"].as_bool() != Some(false)
    {
        bail!("the pull request isn't for this step's branch");
    }
    Ok(())
}

fn check_plan_pull_clean(pr: &serde_json::Value) -> Result<()> {
    if pr["mergeable"].as_str() != Some("MERGEABLE")
        || pr["mergeStateStatus"].as_str() != Some("CLEAN")
        || pr["isDraft"].as_bool() != Some(false)
    {
        bail!("GitHub didn't report the pull request as clean and mergeable");
    }
    Ok(())
}

/// The author of a fetched pull request head that still contains the signed work.
pub(crate) async fn pull_head_author(
    dir: &Path,
    signed: &str,
    head: &str,
) -> Result<Option<String>> {
    if !full_commit_id(signed) || !full_commit_id(head) {
        bail!("the signed work or the pull request's head isn't a full commit ID");
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["merge-base", "--is-ancestor", signed, head])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("running git merge-base")?;
    match out.status.code() {
        Some(0) => {
            let (ok, author) = local_git(dir, &["show", "-s", "--format=%an", head, "--"]).await?;
            if !ok {
                bail!("git couldn't read the head commit's author");
            }
            Ok(Some(author.trim().to_owned()))
        }
        Some(1) => Ok(None),
        _ => bail!(
            "git couldn't check the pull request's ancestry: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// The files a pull request from `head` onto `base` would change: path, lines added
/// and removed (none for a binary file).
async fn changed_files(dir: &Path, base: &str, head: &str) -> Vec<(String, Option<(u64, u64)>)> {
    let range = format!("{base}...{head}");
    let (_, out) = local_git(dir, &["diff", "--numstat", "-M", &range])
        .await
        .unwrap_or_default();
    out.lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '\t');
            let (a, r, path) = (parts.next()?, parts.next()?, parts.next()?);
            Some((path.to_owned(), a.parse().ok().zip(r.parse().ok())))
        })
        .collect()
}

/// Most files compared with the repository's branch to tell whether it has a task
/// branch's changes already.
const MAX_COMPARED_FILES: usize = 200;

/// What git says about task branch `branch`: whether its commit is on the repository's
/// branch (`base`, see [`base_ref`]), its commits that aren't, what a pull request from
/// it would change, and whether the repository's branch has that content already.
async fn local_state(repo: &Repo, base: Option<&str>, branch: &str) -> BranchState {
    let head = format!("refs/heads/{branch}");
    let mut state = BranchState {
        in_base: in_base(repo, branch).await,
        head: local_git(&repo.path, &["rev-parse", "--verify", "--quiet", &head])
            .await
            .map(|(_, sha)| sha.trim().to_owned())
            .unwrap_or_default(),
        ..BranchState::default()
    };
    let Some(base) = base else {
        return state;
    };
    let range = format!("{base}..{head}");
    state.ahead = local_git(&repo.path, &["rev-list", "--count", &range])
        .await
        .ok()
        .and_then(|(_, n)| n.trim().parse().ok())
        .unwrap_or(0);
    let files = changed_files(&repo.path, base, &head).await;
    state.files = files.len() as u32;
    for (_, lines) in &files {
        let (a, r) = lines.unwrap_or_default();
        state.added += a;
        state.removed += r;
    }
    state.same_as_base = state.in_base
        // Nothing to lose: it changes no files.
        || files.is_empty()
        || (files.len() <= MAX_COMPARED_FILES && {
            // Renamed files are named `old => new`: their new path is compared.
            let paths: Vec<String> = files.iter().map(|(p, _)| new_path(p)).collect();
            let mut args = vec!["diff", "--quiet", head.as_str(), base, "--"];
            args.extend(paths.iter().map(String::as_str));
            local_git(&repo.path, &args).await.is_ok_and(|(same, _)| same)
        });
    state
}

/// A `--numstat` path as it is after the change: `a/{b => c}/d` is `a/c/d`, `a => b` is `b`.
fn new_path(path: &str) -> String {
    match (path.find('{'), path.find(" => "), path.find('}')) {
        (Some(open), Some(arrow), Some(close)) if open < arrow && arrow < close => {
            let joined = format!(
                "{}{}{}",
                &path[..open],
                &path[arrow + 4..close],
                &path[close + 1..]
            );
            joined.replace("//", "/")
        }
        (_, Some(arrow), _) => path[arrow + 4..].to_owned(),
        _ => path.to_owned(),
    }
}

/// A commit on a task branch that isn't on the repository's branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchCommit {
    pub commit: String,
    pub unix: u64,
    pub subject: String,
}

/// A file a pull request from a task branch would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    pub path: String,
    /// Lines added and removed (none for a binary file).
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

/// What a pull request from a task branch would carry, to review before opening it
/// (or deleting the branch).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BranchChanges {
    pub branch: String,
    /// The repository's branch it is compared with.
    pub base: String,
    /// Its commits that aren't on the repository's branch, newest first.
    pub commits: Vec<BranchCommit>,
    pub files: Vec<FileChange>,
    /// The unified diff, as a pull request shows it (from where the branches split).
    pub diff: String,
    /// The diff was cut at [`MAX_DIFF_BYTES`].
    pub truncated: bool,
}

/// The most diff a review shows.
pub const MAX_DIFF_BYTES: usize = 400_000;

/// The changes on task branch `branch` of `repo`: its commits, files and diff against
/// the repository's branch (as last fetched).
pub async fn branch_changes(repo: &Repo, branch: &str) -> Result<BranchChanges> {
    if !branch.starts_with("p2p/") {
        bail!("only branches agents' tasks made (p2p/...) are shown here");
    }
    let head = format!("refs/heads/{branch}");
    if !local_git(&repo.path, &["rev-parse", "--verify", "--quiet", &head])
        .await?
        .0
    {
        bail!("{} has no task branch {branch}", repo.slug);
    }
    let base = base_ref(repo)
        .await
        .with_context(|| format!("the clone of {} has no branch {}", repo.slug, repo.branch))?;
    let range = format!("{base}..{head}");
    let (_, log) = local_git(
        &repo.path,
        &["log", "-n", "50", "--format=%h%x09%ct%x09%s", &range],
    )
    .await?;
    let commits = log
        .lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '\t');
            Some(BranchCommit {
                commit: parts.next()?.to_owned(),
                unix: parts.next()?.parse().ok()?,
                subject: parts.next().unwrap_or_default().to_owned(),
            })
        })
        .collect();
    let files = changed_files(&repo.path, &base, &head)
        .await
        .into_iter()
        .map(|(path, lines)| FileChange {
            path,
            added: lines.map(|(a, _)| a),
            removed: lines.map(|(_, r)| r),
        })
        .collect();
    let split = format!("{base}...{head}");
    let (_, mut diff) = local_git(
        &repo.path,
        &["diff", "-M", "--no-color", "--no-ext-diff", &split],
    )
    .await?;
    let truncated = diff.len() > MAX_DIFF_BYTES;
    if truncated {
        let mut cut = MAX_DIFF_BYTES;
        while !diff.is_char_boundary(cut) {
            cut -= 1;
        }
        // At a line's end, so the last line shown is whole.
        cut = diff[..cut].rfind('\n').map_or(cut, |n| n + 1);
        diff.truncate(cut);
    }
    Ok(BranchChanges {
        branch: branch.to_owned(),
        base: repo.branch.clone(),
        commits,
        files,
        diff,
        truncated,
    })
}

/// Whether `branch`'s commit is on the repository's branch (as last fetched, or the
/// clone's own).
async fn in_base(repo: &Repo, branch: &str) -> bool {
    let head = format!("refs/heads/{branch}");
    for base in [
        format!("refs/remotes/origin/{}", repo.branch),
        format!("refs/heads/{}", repo.branch),
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(&repo.path)
            .args(["merge-base", "--is-ancestor", &head, &base])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if status.is_ok_and(|s| s.success()) {
            return true;
        }
    }
    false
}

/// The clone's `p2p/...` branches, newest first.
pub async fn task_branches(repo: &Repo) -> Result<Vec<TaskBranch>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(&repo.path)
        .args([
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)%09%(committerdate:unix)%09%(trailers:key=Refs,valueonly,separator=%x2C)%09%(subject)",
            "refs/heads/p2p/",
        ])
        .stdin(Stdio::null())
        .output()
        .await
        .context("running git")?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let mut parts = l.splitn(4, '\t');
            Some(TaskBranch {
                name: parts.next()?.to_owned(),
                unix: parts.next()?.parse().ok()?,
                issues: parts
                    .next()?
                    .split(',')
                    .map(str::trim)
                    .filter(|r| crate::tracker::valid_ref(r))
                    .map(str::to_owned)
                    .collect(),
                subject: parts.next().unwrap_or_default().to_owned(),
            })
        })
        .collect())
}

/// A folder name for `slug` (`owner/web-app` -> `web-app`).
pub fn default_name(slug: &str) -> Result<String> {
    let name = slug.rsplit('/').next().unwrap_or(slug).replace('.', "-");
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
    let (host, slug) = parse_repo(input, &creds.host)?;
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

/// [`link`] from an explicit clone URL.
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
/// removes the clone. Returns the profile's new shares.
pub fn unlink(
    profile: &crate::Profile,
    name: &str,
    delete: bool,
) -> Result<crate::shares::ShareStore> {
    let mut repos = RepoStore::load(&profile.repos_path())?;
    let repo = repos.get(name)?.clone();
    repos.repos.retain(|r| r.name != name);
    repos.save(&profile.repos_path())?;
    // A skill drafted for it goes too; its saved skill goes with its share.
    let _ = crate::repo_skill::remove_draft(&profile.dir, name);
    let mut shares = profile.shares()?;
    shares.remove(name)?;
    shares.save(&profile.shares_path())?;
    if delete {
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
    }
    Ok(shares)
}

/// The default host for repositories (github.com).
pub fn default_host() -> &'static str {
    DEFAULT_GITHUB_HOST
}

/// A short reason to retry a failed push. An explicit rejection takes precedence over
/// a transient-looking diagnostic elsewhere in git's output.
fn push_retry_reason(stderr: &str) -> Option<String> {
    let mut failed = false;
    let mut explained = false;
    let mut reason = None;
    for line in stderr.lines().map(str::trim) {
        if line.starts_with("! [remote rejected]") && line.ends_with(" (failed)") {
            failed = true;
            continue;
        }
        if line.starts_with("! [rejected]") || line.starts_with("! [remote rejected]") {
            return None;
        }
        if line.starts_with("To ")
            || line.starts_with("! [remote failure]")
            || line.starts_with("error: failed to push some refs")
        {
            continue;
        }
        let detail = line
            .strip_prefix("fatal: unable to access '")
            .and_then(|line| line.split_once("': "))
            .map_or(line, |(_, detail)| detail)
            .to_ascii_lowercase();
        if [
            "non-fast-forward",
            "stale info",
            "protected branch",
            "permission denied",
            "hook declined",
        ]
        .iter()
        .any(|refusal| detail.contains(refusal))
        {
            return None;
        }
        let transient = match push_http_code(&detail) {
            Some(400..=499) => return None,
            Some(code @ 500..=599) => Some(format!("HTTP {code}")),
            _ if detail.contains("internal server error") => Some("Internal Server Error".into()),
            _ if detail.contains("connection reset") || detail.contains("connection was reset") => {
                Some("connection reset".into())
            }
            _ if [
                "timed out",
                "timeout was reached",
                "connection timeout",
                "i/o timeout",
                "handshake timeout",
                "due to timeout",
            ]
            .iter()
            .any(|timeout| detail.contains(timeout))
                || detail.ends_with(": timeout")
                || detail == "timeout" =>
            {
                Some("timeout".into())
            }
            _ => None,
        };
        if let Some(transient) = transient {
            reason.get_or_insert(transient);
        } else if detail.starts_with("remote: error:")
            || line.starts_with("fatal:")
            || line.starts_with("error:")
        {
            explained = true;
        }
    }
    reason.or_else(|| (failed && !explained).then(|| "failed".to_owned()))
}

fn push_http_code(detail: &str) -> Option<u16> {
    let code = if let Some((_, tail)) = detail.split_once("the requested url returned error:") {
        tail.split_ascii_whitespace().next()?
    } else {
        let mut words = detail.split_ascii_whitespace();
        words.find(|word| {
            let word = word.trim_start_matches('(');
            word == "http" || word.starts_with("http/")
        })?;
        let mut code = words.next()?;
        if code == "status" {
            code = words.next()?;
        }
        if code == "code" {
            code = words.next()?;
        }
        code
    };
    let code = code.trim_end_matches([')', ',', ':', ';']);
    if code.len() != 3 {
        return None;
    }
    code.parse().ok()
}

/// Why git failed, in a line: the first line of `e`, at most 200 characters.
pub(crate) fn first_line(e: &anyhow::Error) -> String {
    let text = format!("{e:#}");
    let line = text.lines().next().unwrap_or_default().trim();
    let mut cut: String = line.chars().take(200).collect();
    if line.chars().count() > 200 {
        cut.push('…');
    }
    cut
}

/// Whether `login` can be a GitHub account's login: letters, digits and hyphens (not first
/// or last), then for a managed user (Enterprise Managed Users) an underscore and its
/// enterprise's short code; at most 39 characters.
pub fn login_ok(login: &str) -> bool {
    let (handle, code) = match login.split_once('_') {
        Some((handle, code)) => (handle, Some(code)),
        None => (login, None),
    };
    login.len() <= 39
        && !handle.is_empty()
        && handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !handle.starts_with('-')
        && !handle.ends_with('-')
        && code.is_none_or(|c| !c.is_empty() && c.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// Why GitHub didn't ask a reviewer, in a few words: GitHub's message `said`, shortened when
/// it is one it is known to give.
fn reviewer_refusal(said: &str, slug: &str) -> String {
    if said.contains("not a collaborator") {
        format!("not a collaborator of {slug}")
    } else if said.contains("pull request author") {
        "the pull request's author".to_owned()
    } else if said.is_empty() {
        "GitHub didn't say why".to_owned()
    } else {
        said.trim_start_matches("gh: ").chars().take(200).collect()
    }
}

/// What a pull request from a task's branch carries as proof (see [`branch_proof`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Proof {
    /// In a line, for the web UI: who signed it and how its checks went.
    pub summary: String,
    /// The section appended to the pull request's description.
    pub markdown: String,
}

/// Who asked for the work and what it was part of, and whether the record was pushed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProofContext {
    /// The name this agent's allowlist has for the record's requester.
    pub requester: Option<String>,
    /// What the task was part of on the requester's side (its audit entry's origin),
    /// e.g. "step ui of run 20261121-183724-726e7".
    pub origin: Option<String>,
    /// Whether the notes ref was pushed to the repository with the branch.
    pub notes_pushed: bool,
}

/// The audit entry's origin of the task record `e` is for: the latest entry of the same
/// requester and task id that started no later than the second of its commit (commit
/// times have whole-second resolution).
fn task_origin(
    entries: &[crate::audit::AuditEntry],
    requester_id: &str,
    task_id: u64,
    commit_unix: u64,
) -> Option<String> {
    entries
        .iter()
        .filter(|a| {
            a.peer_id == requester_id
                && a.task_id == task_id
                && a.ts_ms < commit_unix.saturating_add(1).saturating_mul(1000)
        })
        .max_by_key(|a| a.ts_ms)
        .and_then(|a| a.origin.clone())
}

/// The proof for a pull request from task branch `branch` of the clone at `repo`:
/// the record the agent that made its head commit signed for it (kept as a git note
/// on the commit, see [`crate::worktree::NOTES_REF`]), checked here, with who asked
/// for the work (by `profile`'s allowlist and audit log) and the claims of this
/// profile's evidence run that has the record, if any. `notes_pushed` says whether the
/// notes ref went to the repository. None if the head commit has no record (a task of
/// an older version, or someone else's).
pub async fn branch_proof(
    repo: &Path,
    branch: &str,
    profile: &crate::Profile,
    notes_pushed: bool,
) -> Result<Option<Proof>> {
    use crate::evidence::Evidence;
    if !branch.starts_with("p2p/") {
        bail!("only branches agents' tasks made (p2p/...) carry proof");
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}^{{commit}}"))
        .stdin(Stdio::null())
        .output()
        .await
        .context("running git")?;
    if !out.status.success() {
        bail!("there is no branch {branch}");
    }
    let head = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let Some(note) = crate::worktree::read_note(repo, &head).await? else {
        return Ok(None);
    };
    let evidence: Evidence =
        serde_json::from_str(&note).context("reading the commit's signed record")?;
    evidence
        .verify_record()
        .context("the commit's signed record doesn't verify")?;
    let git = evidence
        .git
        .as_ref()
        .filter(|g| g.commit.as_deref() == Some(head.as_str()))
        .with_context(|| format!("the signed record is for another commit than {branch}'s"))?;
    let run = crate::runs::RunRecord::with_evidence(&profile.runs_dir(), &evidence.signature);
    // Names and origins only decorate the proof: without them it says less, not nothing.
    let requester = profile.trust().ok().and_then(|t| {
        t.peers
            .iter()
            .find(|p| p.id.to_string() == evidence.requester_id)
            .map(|p| p.name.clone())
    });
    let commit_unix = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["show", "-s", "--format=%ct", &head])
        .stdin(Stdio::null())
        .output()
        .await
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u64>()
                .ok()
        });
    let origin = commit_unix.and_then(|unix| {
        let entries = crate::audit::AuditLog::read(&profile.audit_path(), 100_000).ok()?;
        task_origin(&entries, &evidence.requester_id, evidence.task_id, unix)
    });
    let ctx = ProofContext {
        requester,
        origin,
        notes_pushed,
    };
    let checks = if evidence.checks.is_empty() {
        "no checks ran".to_owned()
    } else {
        evidence
            .checks
            .iter()
            .map(|c| {
                let why = c.warning(true).map(|why| format!(" ({why})"));
                format!("{} {}{}", c.short_mark(), c.name, why.unwrap_or_default())
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    Ok(Some(Proof {
        summary: format!(
            "Signed by {} for {}: {checks}{}{}{}",
            evidence.signer,
            requester_label(&evidence, &ctx),
            run.as_ref()
                .map(|r| format!("; evidence run {}: {}", r.id, r.verdict_line()))
                .unwrap_or_default(),
            ctx.origin
                .as_ref()
                .map(|o| format!("; as {o}"))
                .unwrap_or_default(),
            if ctx.notes_pushed {
                ""
            } else {
                "; the record stays on this agent's machine"
            }
        ),
        markdown: crate::redact::redact(&proof_markdown(&evidence, git, run.as_ref(), &ctx)).0,
    }))
}

/// How to name the requester of `e`: its allowlisted name, else the key's start.
fn requester_label(e: &crate::evidence::Evidence, ctx: &ProofContext) -> String {
    let prefix: String = e.requester_id.chars().take(10).collect();
    match ctx.requester.as_deref() {
        Some(name) => format!("{} ({prefix})", clean_name(name)),
        None => prefix,
    }
}

fn clean_name(name: &str) -> String {
    name.replace(['`', '*', '\r', '\n'], "")
}

/// "step ui of boss's evidence run R (ask boss for it: ...)" for origin "step ui of run R".
fn origin_sentence(origin: &str, requester: Option<&str>) -> String {
    let who = match requester {
        Some(n) => clean_name(n),
        None => "the requester".to_owned(),
    };
    match origin.split_once(" of run ") {
        Some((what, run)) => format!(
            "as {what} of {who}'s evidence run {run} (ask {who} for it: `proofkin runs verify --file`)"
        ),
        None => format!("as {origin}"),
    }
}

/// The pull request section for commit record `e` and the evidence run that has it.
fn proof_markdown(
    e: &crate::evidence::Evidence,
    git: &crate::evidence::GitCommit,
    run: Option<&crate::runs::RunRecord>,
    ctx: &ProofContext,
) -> String {
    let code = |text: &str| text.replace('`', "'");
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let commit = git.commit.as_deref().unwrap_or_default();
    let prefix: String = e.requester_id.chars().take(10).collect();
    let requester = match ctx.requester.as_deref() {
        Some(name) => format!("**{}** ({prefix})", clean_name(name)),
        None => format!("agent `{prefix}`"),
    };
    let mut md = format!(
        "\n\n---\n\n### Proof\n\nCommit `{}` ({} file{}) was made by the agent **{}**{} for {requester}, \
         and signed with its key `{}`.\n\n",
        commit.chars().take(12).collect::<String>(),
        git.files.len(),
        plural(git.files.len()),
        code(&e.signer),
        e.provider.map(|p| format!(" ({p})")).unwrap_or_default(),
        e.signer_id
    );
    if let Some(origin) = &ctx.origin {
        md += &format!(
            "The task was done {}.\n\n",
            origin_sentence(origin, ctx.requester.as_deref())
        );
    }

    if e.checks.is_empty() {
        md += "No checks ran after the model: the change rests on the model's word and your review.\n";
    } else {
        md += &format!(
            "Checks its runtime ran on the change after the model finished ({} attempt{}):\n\n",
            e.attempts,
            plural(e.attempts as usize)
        );
        // The pull request's CI decides on a check that fails without the change too.
        for c in &e.checks {
            md += &format!("- {}\n", c.line(true));
        }
    }
    if let Some(run) = run {
        md += &format!(
            "\nEvidence run `{}` of {}: **{}**\n",
            run.id,
            code(&run.boss),
            run.verdict_line()
        );
        let results = run.claim_results();
        if !results.is_empty() {
            md += "\n| Claim | Statement | Verdict |\n| --- | --- | --- |\n";
            for r in &results {
                md += &format!(
                    "| {} | {} | {} |\n",
                    r.claim.id,
                    r.claim.text.replace('|', "\\|").replace(['\r', '\n'], " "),
                    r.verdict.label()
                );
            }
        }
    }
    md += if ctx.notes_pushed {
        "\n<sub>Proofkin checked the record's Ed25519 signature before attaching it. The record is the git note \
         `refs/notes/proofkin` on the commit in this repository; fetch it with \
         `git fetch origin refs/notes/proofkin:refs/notes/proofkin`.</sub>\n"
    } else {
        "\n<sub>Proofkin checked the record's Ed25519 signature before attaching it. The record is the git note \
         `refs/notes/proofkin` on the commit, but pushing it to this repository failed: it stays on this \
         agent's machine.</sub>\n"
    };
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_on_batch_branches_is_read_from_the_workflows_push_filters() {
        const CI: &str = ".github/workflows/ci.yml";
        let ci = |on: &str| vec![(CI.to_owned(), format!("name: CI\n{on}"))];
        let covered = [
            "on: push",
            "on: [push, pull_request]",
            "'on':\n  push:\n  pull_request:",
            "on:\n- pull_request\n- push",
            "true:\n  push: {}",
            "on:\n  push:\n    branches: [main, 'proofkin/queue/**']",
            "on:\n  push:\n    branches:\n    - main\n    - proofkin/queue/*  # batches",
            "on:\n  push:\n    branches:\n      - 'proofkin/**'\n      - '!proofkin/old/**'",
            "on:\n  push:\n    branches-ignore: [main]\n    paths: ['src/**']",
        ];
        for on in covered {
            assert_eq!(batch_trigger_missing(&ci(on)), None, "{on}");
        }
        let filtered = "CI doesn't run on batch branches: add 'proofkin/queue/**' to the push \
                        branches of .github/workflows/ci.yml";
        let no_push = "CI doesn't run on batch branches: add a push trigger for them to \
                       .github/workflows/ci.yml (on: push: branches: ['proofkin/queue/**'])";
        let missing = [
            (
                "on:\n  push:\n    branches: [main]\n  pull_request:",
                filtered,
            ),
            (
                "on:\n  push:\n    branches: ['**', '!proofkin/queue/*']",
                filtered,
            ),
            (
                "on:\n  push:\n    branches-ignore: ['proofkin/**']",
                filtered,
            ),
            ("on:\n  push:\n    tags: ['v*']", filtered),
            (
                "on:\n  pull_request:\n    branches: [main]  # push: not here",
                no_push,
            ),
            ("on: [pull_request, workflow_dispatch]", no_push),
        ];
        for (on, why) in missing {
            assert_eq!(batch_trigger_missing(&ci(on)).as_deref(), Some(why), "{on}");
        }
        // Any one workflow that runs on them is enough.
        let mut both = ci("on: pull_request");
        both.push((
            ".github/workflows/queue.yml".into(),
            "on:\n  push:\n".into(),
        ));
        assert_eq!(batch_trigger_missing(&both), None);
        assert_eq!(
            batch_trigger_missing(&[]).as_deref(),
            Some("the repository has no GitHub Actions workflows to run CI on batch branches")
        );
    }

    #[test]
    fn only_merge_refusals_that_pass_are_retried() {
        for (said, passes) in [
            (
                "GraphQL: Base branch was modified. Review and try the merge again. \
                 (mergePullRequest)",
                Some("base branch was modified"),
            ),
            (
                "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
                Some("a GitHub server error"),
            ),
            (MERGE_NO_ANSWER, Some("no answer in time")),
            (
                "GraphQL: You have exceeded a secondary rate limit.",
                Some("a secondary rate limit"),
            ),
            (
                "GraphQL: Pull Request is not mergeable (mergePullRequest)",
                Some("GitHub was still checking whether it can be merged"),
            ),
            (
                "GraphQL: At least 1 approving review is required by reviewers with write \
                 access. (mergePullRequest)",
                None,
            ),
            ("GraphQL: Required status check \"ci\" is expected.", None),
            (
                "GraphQL: Merge commits are not allowed on this repository.",
                None,
            ),
            ("GraphQL: Pull Request has merge conflicts", None),
            (
                "GraphQL: Head branch was modified. Review and try the merge again.",
                None,
            ),
            ("write access required", None),
            ("could not resolve to a repository", None),
        ] {
            assert_eq!(MergeRefusal::new(said).passes(), passes, "{said}");
        }
    }

    #[test]
    fn only_transient_git_push_refusals_are_retried() {
        let failed = " ! [remote rejected] p2p/boss/1 -> p2p/boss/1 (failed)";
        let eol = char::from(10).to_string();
        let with_progress = [
            "remote: Resolving deltas: 100%, done.",
            failed,
            "error: failed to push some refs to 'origin'",
        ]
        .join(&eol);
        for (stderr, reason) in [
            (failed, "failed"),
            (&with_progress, "failed"),
            ("remote: Internal Server Error", "Internal Server Error"),
            ("error: RPC failed; HTTP 502 curl 22", "HTTP 502"),
            ("remote: Service Unavailable (HTTP 503)", "HTTP 503"),
            (
                "fatal: unable to access 'origin': The requested URL returned error: 504",
                "HTTP 504",
            ),
            ("error: RPC failed; HTTP/2 599", "HTTP 599"),
            (
                "fatal: unable to access 'origin': Received HTTP code 502 from proxy",
                "HTTP 502",
            ),
            (
                "error: RPC failed; curl 56 Recv failure: Connection was reset",
                "connection reset",
            ),
            ("fatal: Connection reset by peer", "connection reset"),
            ("error: RPC failed; curl 28 Operation timed out", "timeout"),
            ("fatal: Failed to connect: Timeout was reached", "timeout"),
        ] {
            assert_eq!(
                push_retry_reason(stderr).as_deref(),
                Some(reason),
                "{stderr}"
            );
        }
        for stderr in [
            " ! [rejected] src -> dst (non-fast-forward)",
            " ! [rejected] src -> dst (stale info)",
            " ! [remote rejected] src -> dst (protected branch hook declined)",
            "fatal: Permission denied (publickey).",
            " ! [remote rejected] src -> dst (pre-receive hook declined)",
            " ! [remote rejected] src -> dst (failed to update ref)",
            "remote: rate limit exceeded (HTTP 429)",
            "fatal: unable to access 'origin': The requested URL returned error: 403",
            "error: RPC failed; HTTP 5020 curl 22",
            "fatal: unable to access 'connection reset': Could not resolve host",
            "error: failed to push some refs to 'origin'",
            "",
        ] {
            assert_eq!(push_retry_reason(stderr), None, "{stderr}");
        }
        for detail in [
            "remote: error: GH006: Protected branch update failed for refs/heads/main.",
            "remote: Permission denied",
            "remote: error: commit message doesn't match repository rules",
        ] {
            let stderr = [detail, failed].join(&eol);
            assert_eq!(push_retry_reason(&stderr), None, "{stderr}");
        }
        let mixed = [
            "remote: Internal Server Error",
            " ! [remote rejected] src -> dst (pre-receive hook declined)",
        ]
        .join(&eol);
        assert_eq!(push_retry_reason(&mixed), None);
    }

    #[test]
    fn reviewers_are_github_logins_and_a_refusal_says_why_in_a_few_words() {
        for ok in [
            "octocat",
            "a",
            "mc-belton",
            "A1-b2",
            "mona-cat_octo",
            "beltoalb_microsoft",
        ] {
            assert!(login_ok(ok), "{ok}");
        }
        let long = "a".repeat(40);
        for bad in [
            "",
            "-x",
            "x-",
            "_x",
            "x_",
            "a_b_c",
            "a-_b",
            "a_b-c",
            "a.b",
            "a b",
            "@x",
            long.as_str(),
        ] {
            assert!(!login_ok(bad), "{bad}");
        }
        assert_eq!(
            reviewer_refusal(
                "Reviews may only be requested from collaborators. One or more of the users or teams you specified is not a collaborator of the acme/app repository.",
                "acme/app"
            ),
            "not a collaborator of acme/app"
        );
        assert_eq!(
            reviewer_refusal(
                "Review cannot be requested from pull request author.",
                "acme/app"
            ),
            "the pull request's author"
        );
        assert_eq!(reviewer_refusal("", "acme/app"), "GitHub didn't say why");
        assert_eq!(
            reviewer_refusal("gh: Not Found (HTTP 404)", "acme/app"),
            "Not Found (HTTP 404)"
        );
    }

    #[test]
    fn renamed_files_are_compared_at_their_new_path() {
        assert_eq!(new_path("src/a.rs"), "src/a.rs");
        assert_eq!(new_path("old.txt => new.txt"), "new.txt");
        assert_eq!(new_path("src/{old => new}/a.rs"), "src/new/a.rs");
        assert_eq!(new_path("src/{ => sub}/a.rs"), "src/sub/a.rs");
        assert_eq!(new_path("src/{sub => }/a.rs"), "src/a.rs");
    }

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
        for bad in [
            "proofkin",
            "a/b/c/d",
            "owner/../x",
            "owner/re po",
            "https://github.com/o/r?x=1",
            "-x/../y",
        ] {
            assert!(parse_repo(bad, gh).is_err(), "{bad}");
        }
        assert_eq!(default_name("owner/web.app").unwrap(), "web-app");
        let creds = GithubCredentials {
            user: "u".into(),
            host: "github.com".into(),
            token: "s3cret".into(),
        };
        assert!(!format!("{creds:?}").contains("s3cret"));
    }

    fn record() -> (crate::evidence::Evidence, crate::evidence::GitCommit) {
        let key = iroh::SecretKey::generate();
        let requester = iroh::SecretKey::generate();
        let e = crate::evidence::Evidence::new(
            crate::evidence::EvidenceKind::Task,
            "worker",
            key.public(),
            requester.public(),
            7,
        );
        let git = crate::evidence::GitCommit {
            branch: "p2p/boss/7-1".into(),
            base: "abc".into(),
            commit: Some("0123456789abcdef".into()),
            files: vec!["a.txt".into()],
            patch_sha256: None,
            merged: None,
            left_out: Vec::new(),
        };
        (e, git)
    }

    #[test]
    fn the_proof_warns_about_a_check_that_fails_without_the_change_and_says_ci_decides() {
        let (mut e, git) = record();
        let check =
            |name: &str, passed: bool, fails_without_change: bool| crate::evidence::CheckResult {
                name: name.into(),
                command: format!("run {name}"),
                exit_code: Some(if passed { 0 } else { 1 }),
                passed,
                fails_without_change,
                millis: 1_230_300,
                output: String::new(),
                cost: None,
            };
        e.checks = vec![
            check("fmt", true, false),
            check("claims", false, true),
            check("clippy", false, false),
        ];
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(md.contains("- ✅ `fmt`: exit 0 in 1230.3s\n"), "{md}");
        assert!(
            md.contains(
                "- ⚠️ `claims`: exit 1 in 1230.3s; it fails on this worker without the change \
                 too, so the pull request's CI decides\n"
            ),
            "{md}"
        );
        assert!(md.contains("- ❌ `clippy`: exit 1 in 1230.3s\n"), "{md}");
    }

    #[test]
    fn the_proof_names_who_asked_what_it_was_part_of_and_where_the_record_is() {
        let (e, git) = record();
        let prefix: String = e.requester_id.chars().take(10).collect();
        let ctx = ProofContext {
            requester: Some("boss".into()),
            origin: Some("step ui of run 20261121-183724-726e7".into()),
            notes_pushed: true,
        };
        let md = proof_markdown(&e, &git, None, &ctx);
        assert!(md.contains(&format!("for **boss** ({prefix})")), "{md}");
        assert!(
            md.contains(
                "as step ui of boss's evidence run 20261121-183724-726e7 \
                 (ask boss for it: `proofkin runs verify --file`)"
            ),
            "{md}"
        );
        assert!(
            md.contains("on the commit in this repository")
                && md.contains("git fetch origin refs/notes/proofkin:refs/notes/proofkin"),
            "{md}"
        );
        assert!(!md.contains("stays on this agent's machine"), "{md}");
    }

    #[test]
    fn the_proof_without_a_name_or_origin_falls_back_and_admits_an_unpushed_record() {
        let (e, git) = record();
        let prefix: String = e.requester_id.chars().take(10).collect();
        let md = proof_markdown(&e, &git, None, &ProofContext::default());
        assert!(md.contains(&format!("for agent `{prefix}`")), "{md}");
        assert!(!md.contains("The task was done"), "{md}");
        assert!(
            md.contains("it stays on this agent's machine") && !md.contains("git fetch"),
            "{md}"
        );
        // An origin that isn't an evidence run has nothing to ask for.
        let ctx = ProofContext {
            origin: Some("task #3".into()),
            ..ProofContext::default()
        };
        let md = proof_markdown(&e, &git, None, &ctx);
        assert!(md.contains("The task was done as task #3."), "{md}");
        let ctx = ProofContext {
            origin: Some("step fix of run r1".into()),
            ..ProofContext::default()
        };
        assert!(
            proof_markdown(&e, &git, None, &ctx).contains("ask the requester for it"),
            "unnamed requester"
        );
    }

    #[test]
    fn the_task_a_record_is_for_is_the_latest_one_that_started_before_its_commit() {
        let entry =
            |peer_id: &str, task_id: u64, ts_ms: u64, origin: &str| crate::audit::AuditEntry {
                ts_ms,
                peer: "boss".into(),
                peer_id: peer_id.into(),
                task_id,
                provider: crate::llm::Provider::Copilot,
                share: String::new(),
                access: None,
                outcome: crate::audit::Outcome::Done,
                duration_ms: 1,
                prompt_sha256: String::new(),
                prompt_chars: 0,
                error: None,
                origin: Some(origin.into()),
                team: false,
                model: None,
                fallback: None,
                usage: None,
                agent: None,
                attempts: None,
                checks: None,
                workspace_processes: None,
                refused_by: None,
                approval_note: None,
                automatic_merge: false,
                account: None,
                mcp: Vec::new(),
            };
        let entries = [
            entry("a", 7, 1_000_000, "step old of run r0"),
            entry("a", 7, 2_000_000, "step ui of run r1"),
            entry("a", 7, 3_001_500, "step later of run r2"),
            entry("b", 7, 2_500_000, "step other of run r3"),
            entry("a", 8, 2_500_000, "step other of run r4"),
        ];
        let origin = |id: &str, task: u64, commit: u64| task_origin(&entries, id, task, commit);
        assert_eq!(origin("a", 7, 3_000).as_deref(), Some("step ui of run r1"));
        assert_eq!(
            origin("a", 7, 4_000).as_deref(),
            Some("step later of run r2")
        );
        assert_eq!(origin("a", 7, 500), None);
        assert_eq!(origin("c", 7, 4_000), None);
    }
}
