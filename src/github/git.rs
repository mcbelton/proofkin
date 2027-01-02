//! git with the account's token: cloning linked repositories, keeping their clones in
//! sync with GitHub, and pushing task branches and their records, trying again when GitHub
//! refuses a push for a moment.

use std::io::ErrorKind;

use tokio::io::AsyncWriteExt;

use super::transient::{Said, http_status, retry_wait};
use super::*;

/// Serializes clone updates and lets a task pin the base from its own fetch.
static UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PUSH_RETRY_DELAYS: &[u64] = &[5, 15, 45];

/// How many milliseconds a fetch waits before each new try after another git in the same clone
/// got to the ref it updates first ([`lost_ref_race`]).
const REF_RACE_DELAYS: [u64; 5] = [100, 200, 400, 800, 1600];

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

/// How the stop a task reports when GitHub kept refusing its push begins (see
/// [`PushRefused::stop`]).
const PUSH_REFUSED_STOP: &str = "GitHub refused the push";

impl PushRefused {
    /// The stop a task that ended on it reports to its requester (its result's `stopped`).
    pub(crate) fn stop(&self) -> String {
        format!("{PUSH_REFUSED_STOP} ({}) after retries", self.reason)
    }

    /// Whether `stop`, a task's reported stop, is one: GitHub, not the task's peer going
    /// away, stopped it.
    pub(crate) fn is_stop(stop: &str) -> bool {
        stop.starts_with(PUSH_REFUSED_STOP)
    }
}

tokio::task_local! {
    /// Retry notices belong to the current pull request step, not to concurrent pushes: a
    /// push's, and those of its rounds' calls to GitHub ([`super::retry_transient`]).
    pub(crate) static PUSH_PROGRESS: Box<dyn Fn(String) + Send + Sync>;
}

/// What git's `core.hooksPath` is set to so it runs no hook: a folder in Proofkin's home that
/// nothing writes to (git finds no hook in a folder that isn't there), else a path no folder
/// can be at.
pub(crate) fn no_hooks_path() -> String {
    match crate::profile::data_root() {
        Ok(root) => root.join(".no-hooks").to_string_lossy().into_owned(),
        Err(_) if cfg!(windows) => "NUL".to_owned(),
        Err(_) => "/dev/null".to_owned(),
    }
}

fn subcommand<'a>(args: &[&'a str]) -> &'a str {
    let mut words = args;
    while let ["-c", _, rest @ ..] = words {
        words = rest;
    }
    words.first().copied().unwrap_or_default()
}

/// Whether git with `args` only reads or changes the clone, so needs no token. One that isn't
/// known gets it.
fn stays_local(args: &[&str]) -> bool {
    matches!(
        subcommand(args),
        "add"
            | "branch"
            | "cat-file"
            | "check-ref-format"
            | "commit"
            | "init"
            | "log"
            | "notes"
            | "rev-list"
            | "rev-parse"
            | "symbolic-ref"
            | "update-ref"
    )
}

/// [`GithubCredentials::git_env_with`] for a command that [`stays_local`].
fn local_git_env() -> Vec<(String, String)> {
    own_git_env(vec![("core.hooksPath".into(), no_hooks_path())])
}

/// The git to run. Like PROOFKIN_GH, PROOFKIN_GIT can select a fake in integration tests.
fn git_program() -> PathBuf {
    crate::profile::env_setting_os("GIT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("git"))
}

/// git with `args` in `dir`, with the environment `env` and no inherited credentials.
fn git_command(dir: Option<&Path>, args: &[&str], env: Vec<(String, String)>) -> Command {
    let mut cmd = Command::new(git_program());
    if let Some(dir) = dir {
        cmd.arg("-C").arg(dir);
    }
    cmd.args(args).stdin(Stdio::null()).kill_on_drop(true);
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    cmd.envs(env);
    cmd
}

/// Runs git with [`local_git_env`].
async fn git_without_token(dir: Option<&Path>, args: &[&str]) -> Result<Output> {
    git_command(dir, args, local_git_env())
        .output()
        .await
        .context("running git")
}

/// What a git command that needs no token prints in the clone `dir`. None when it exits with 1,
/// as `merge-base --is-ancestor` does for no, and `merge-tree` for a conflict.
async fn git_unless_no(dir: &Path, args: &[&str]) -> Result<Option<String>> {
    let out = git_without_token(Some(dir), args).await?;
    match out.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())),
        Some(1) => Ok(None),
        _ => bail!(
            "git {} failed: {}",
            subcommand(args),
            String::from_utf8_lossy(&out.stderr).trim()
        ),
    }
}

/// The `.gitattributes` files in the clone `dir` that git could read for `files`, paths in it that
/// each end in a NUL. None when that can't be told.
fn attribute_files(dir: &Path, files: &[u8]) -> Option<Vec<String>> {
    let files = std::str::from_utf8(files).ok()?;
    let folders: std::collections::BTreeSet<&str> = files
        .split_terminator('\0')
        .flat_map(|file| file.match_indices('/').map(|(end, _)| &file[..=end]))
        .chain([""])
        .collect();
    let mut found = Vec::new();
    for folder in folders {
        let name = format!("{folder}.gitattributes");
        match std::fs::symlink_metadata(dir.join(&name)) {
            Ok(_) => found.push(name),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return None,
        }
    }
    Some(found)
}

/// Whether a fast-forward of the clone `dir` to `to` checks out no file that its attributes, as
/// they are there, give a filter. False too when that can't be told, such as with a git before
/// 2.40, or when the clone has a `.gitattributes` that `to` hasn't: git's checkout reads that one,
/// and `check-attr --source` doesn't.
async fn runs_no_filter(git: &Path, dir: &Path, to: &str) -> bool {
    let command = |args: &[&str]| {
        let mut cmd = Command::new(git);
        cmd.arg("-C").arg(dir).args(args).envs(local_git_env());
        for var in INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd.kill_on_drop(true);
        cmd
    };
    let changed = ["diff", "--name-only", "--no-renames", "--diff-filter=d"];
    let changed = command(&[&changed[..], &["-z", "HEAD", to, "--"]].concat())
        .stdin(Stdio::null())
        .output()
        .await;
    let Some(changed) = changed.ok().filter(|out| out.status.success()) else {
        return false;
    };
    if changed.stdout.is_empty() {
        return true;
    }
    let Some(attributes) = attribute_files(dir, &changed.stdout) else {
        return false;
    };
    if !attributes.is_empty() {
        let mut args = vec!["ls-tree", "-z", "--name-only", "--full-tree", to, "--"];
        args.extend(attributes.iter().map(String::as_str));
        let known = command(&args).stdin(Stdio::null()).output().await;
        let Some(known) = known.ok().filter(|out| out.status.success()) else {
            return false;
        };
        let known: Vec<_> = known.stdout.split(|byte| *byte == 0).collect();
        if !attributes
            .iter()
            .all(|name| known.contains(&name.as_bytes()))
        {
            return false;
        }
    }
    let filters = command(&["check-attr", "-z", "--stdin", "--source", to, "filter"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut filters) = filters else {
        return false;
    };
    let Some(mut stdin) = filters.stdin.take() else {
        return false;
    };
    let (_, said) = tokio::join!(
        async move { stdin.write_all(&changed.stdout).await },
        filters.wait_with_output(),
    );
    let Some(said) = said.ok().filter(|out| out.status.success()) else {
        return false;
    };
    // For each file: its path, `filter` and what that is.
    let fields: Vec<_> = said.stdout.split(|byte| *byte == 0).collect();
    let (files, _) = fields.as_chunks::<3>();
    let unfiltered = |[_, _, filter]: &[&[u8]; 3]| matches!(*filter, b"unspecified" | b"unset");
    !files.is_empty() && files.iter().all(unfiltered)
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

/// git configuration `entries`, as the environment variables git reads them from.
fn config_env(entries: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut env = vec![("GIT_CONFIG_COUNT".to_owned(), entries.len().to_string())];
    for (at, (key, value)) in entries.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{at}"), key));
        env.push((format!("GIT_CONFIG_VALUE_{at}"), value));
    }
    env
}

/// The environment of the agent's own git calls, with the git configuration `config`: no
/// credential helper and no prompt.
fn own_git_env(mut config: Vec<(String, String)>) -> Vec<(String, String)> {
    // An empty value clears every helper set before it, those for one address
    // (credential.<url>.helper) too. git reads this configuration last.
    config.push(("credential.helper".into(), String::new()));
    let mut env = config_env(config);
    env.extend(
        [
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_ASKPASS", ""),
            ("GCM_INTERACTIVE", "never"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    env
}

/// `token` as git sends it to the host.
fn basic(token: &str) -> String {
    data_encoding::BASE64.encode(format!("x-access-token:{token}").as_bytes())
}

/// The host that `line` of git's words says wanted another sign-in: git asks for one, or gives
/// up, only once the host answered 401.
fn unauthorized_host(line: &str) -> Option<&str> {
    let (_, rest) = [
        "could not read Username for '",
        "could not read Password for '",
        "Authentication failed for '",
    ]
    .iter()
    .find_map(|words| line.split_once(words))?;
    let (url, _) = rest.split_once('\'')?;
    let (_, address) = url.split_once("://")?;
    let authority = address.split('/').next()?;
    authority.rsplit('@').next()
}

impl GithubCredentials {
    /// The git configuration that authenticates to the host with `token`, and runs none of the
    /// repository's hooks: a clone's `.git/hooks` or its `core.hooksPath` folder (husky's,
    /// lefthook's) would otherwise run on a fast-forward or a push, with the token in their
    /// environment (#2523).
    fn token_config(&self, token: &str) -> Vec<(String, String)> {
        vec![
            (
                format!("http.https://{}/.extraheader", self.host),
                format!("AUTHORIZATION: basic {}", basic(token)),
            ),
            ("core.hooksPath".into(), no_hooks_path()),
        ]
    }

    /// The environment of a plugin's clone with `token`, which leaves the machine's credential
    /// helpers on.
    fn plugin_git_env(&self, token: &str) -> Vec<(String, String)> {
        let mut env = config_env(self.token_config(token));
        env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
        env
    }

    /// The environment of the agent's own git calls with `token`, for one git command: the
    /// token, no hooks, and no credential helper or prompt. When the host refuses the token, a
    /// helper's credentials would go out beside it as a second Authorization header, and the
    /// host's answer to that (400, *Duplicate header*) would hide the refusal (#4604).
    pub(crate) fn git_env_with(&self, token: &str) -> Vec<(String, String)> {
        own_git_env(self.token_config(token))
    }

    /// What a failed git said, without its `token`. git doesn't show a host's answer 401: it
    /// says that it can't ask for a sign-in, so this says first that the host refused the token.
    fn git_failure(&self, token: &str, stderr: &str) -> String {
        let mut said = stderr.trim().to_owned();
        if !token.is_empty() {
            for secret in [basic(token).as_str(), token] {
                said = said.replace(secret, "[REDACTED]");
            }
        }
        let refused = said
            .lines()
            .filter_map(unauthorized_host)
            .any(|host| host.eq_ignore_ascii_case(&self.host));
        if refused {
            format!("{} refused the token (401): {said}", self.host)
        } else {
            said
        }
    }

    async fn git(&self, dir: Option<&Path>, args: &[&str]) -> Result<String> {
        self.run_git(dir, args, &[], git_token_refused).await
    }

    async fn push_refs(&self, dir: &Path, args: &[&str]) -> Result<()> {
        self.run_git(Some(dir), args, PUSH_RETRY_DELAYS, git_token_refused)
            .await
            .map(drop)
    }

    /// Runs git with `args`, and once more with the token read again if what it said is
    /// `refused`.
    async fn run_git(
        &self,
        dir: Option<&Path>,
        args: &[&str],
        retry_delays: &[u64],
        refused: fn(&Output) -> bool,
    ) -> Result<String> {
        // The token is read for each try: it can expire while an earlier one ran or waited.
        retry_git(args, retry_delays, || async move {
            if stays_local(args) {
                return git_without_token(dir, args).await;
            }
            let mut ran = false;
            let done = self
                .call(refused, |token| {
                    ran = true;
                    let cmd = git_command(dir, args, self.git_env_with(&token));
                    async move { self.git_output(cmd, &token).await }
                })
                .await;
            // A fast-forward itself is local. Only a filter that fetches the files it checks out
            // (Git LFS) uses the token, and without one it could use another account's.
            if done.is_err()
                && !ran
                && let (Some(dir), ["merge", .., to]) = (dir, args)
                && runs_no_filter(&git_program(), dir, to).await
            {
                return git_without_token(Some(dir), args).await;
            }
            done
        })
        .await
    }

    /// What the git command that `run` runs with the environment [`Self::plugin_git_env`] says,
    /// run once more with a new token if the host refused the first ([`GithubCredentials::call`]).
    pub(crate) async fn with_plugin_git_env<Fut>(
        &self,
        mut run: impl FnMut(Vec<(String, String)>) -> Fut,
    ) -> Result<Output>
    where
        Fut: Future<Output = Result<Output>>,
    {
        self.call(git_token_refused, |token| run(self.plugin_git_env(&token)))
            .await
    }

    /// Runs `cmd`, which has `token`; a failure's words are [`Self::git_failure`]'s.
    async fn git_output(&self, mut cmd: Command, token: &str) -> Result<Output> {
        let mut out = cmd.output().await.context("running git")?;
        if !out.status.success() {
            let said = String::from_utf8_lossy(&out.stderr);
            out.stderr = self.git_failure(token, &said).into_bytes();
        }
        Ok(out)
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
        let fetch = ["fetch", "-q", "origin", &repo.branch];
        retry_ref_race(|| self.git(dir, &fetch)).await?;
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

    /// Pushes `commit`, made on `head`, to lessons pull request branch `branch`
    /// (`proofkin/lessons-...`, #2462), but only while that branch is still at `head`: it
    /// overwrites no commit pushed meanwhile.
    pub(crate) async fn push_lessons_commit(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        commit: &str,
    ) -> Result<()> {
        if !branch.starts_with("proofkin/lessons-") {
            bail!("only lessons pull requests' branches (proofkin/lessons-...) are pushed here");
        }
        if !full_commit_id(head) {
            bail!("the pull request's head isn't a full commit ID");
        }
        let dir = Some(repo.path.as_path());
        let parent = self
            .git(dir, &["rev-parse", &format!("{commit}^1")])
            .await?;
        if parent != head {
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

    /// Fetches the actual tip of a pull request's base or head branch.
    pub(crate) async fn fetch_pr_branch(&self, repo: &Repo, branch: &str) -> Result<String> {
        let source = format!("refs/heads/{branch}");
        let target = format!("refs/remotes/origin/{branch}");
        let dir = Some(repo.path.as_path());
        self.git(dir, &["check-ref-format", &source]).await?;
        let refspec = format!("+{source}:{target}");
        let fetch = ["fetch", "-q", "--no-tags", "origin", &refspec];
        retry_ref_race(|| self.git(dir, &fetch)).await?;
        self.git(
            dir,
            &["rev-parse", "--verify", &format!("{target}^{{commit}}")],
        )
        .await
    }

    /// Whether `updated`, a merge commit on `from`, is what GitHub's update-branch API makes: the
    /// pull request's branch is at it, it merged a commit of the base branch, and it holds just
    /// what git's own merge of the two does. Fetches both branches into `repo`'s clone.
    pub(crate) async fn only_merged_base(
        &self,
        repo: &Repo,
        from: &str,
        updated: &UpdatedHead,
    ) -> Result<bool> {
        let UpdatedHead {
            head,
            merged,
            branch,
            base,
        } = updated;
        let tip = self.fetch_pr_branch(repo, branch).await?;
        if !tip.eq_ignore_ascii_case(head) {
            return Ok(false);
        }
        let base = self.fetch_pr_branch(repo, base).await?;
        let dir = repo.path.as_path();
        let of_base = ["merge-base", "--is-ancestor", merged, &base];
        if git_unless_no(dir, &of_base).await?.is_none() {
            return Ok(false);
        }
        let merge = ["merge-tree", "--write-tree", "--no-messages", from, merged];
        let Some(merge) = git_unless_no(dir, &merge).await? else {
            return Ok(false);
        };
        let tree = format!("{head}^{{tree}}");
        let tree = self
            .git(Some(dir), &["rev-parse", "--verify", &tree])
            .await?;
        Ok(merge == tree)
    }

    /// The default branch of `repo` on its host, as it is now; none if the host names none.
    pub(crate) async fn default_branch(&self, repo: &Repo) -> Result<Option<String>> {
        let args = ["ls-remote", "--symref", "origin", "HEAD"];
        let said = self.git(Some(&repo.path), &args).await?;
        Ok(said.lines().find_map(|line| {
            let (branch, name) = line.strip_prefix("ref: refs/heads/")?.split_once('\t')?;
            (name == "HEAD").then(|| branch.to_owned())
        }))
    }

    /// Publishes a commit made on `head`, but only if the remote branch is still at `head`.
    /// With `merge`, the commit is made on `merge`, a merge of the base into `head`, and both
    /// are published. With `late`, a merge of the base's latest commit into the commit made
    /// right before the push (#2804), `late` is published on top of them. The lease also
    /// prevents recreating a branch that was deleted while the model worked. The branch is a
    /// task's (`p2p/...`) or a lessons pull request's (`proofkin/lessons-...`) that a worker
    /// repairs for the boss (#2816).
    pub(crate) async fn push_pr_commit(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        merge: Option<&str>,
        commit: &str,
        late: Option<&str>,
    ) -> Result<()> {
        let push = self
            .pr_commit_push(repo, branch, head, merge, commit, late)
            .await?;
        self.push_refs(&repo.path, &push.each_ref().map(String::as_str))
            .await
    }

    /// [`Self::push_pr_commit`] for a caller that itself pushes again with a fresh token
    /// (#4604): a refused token fails this push at once.
    pub(crate) async fn push_pr_commit_once(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        merge: Option<&str>,
        commit: &str,
        late: Option<&str>,
    ) -> Result<()> {
        let push = self
            .pr_commit_push(repo, branch, head, merge, commit, late)
            .await?;
        let args = push.each_ref().map(String::as_str);
        self.run_git(Some(&repo.path), &args, PUSH_RETRY_DELAYS, |_| false)
            .await
            .map(drop)
    }

    /// The arguments of [`Self::push_pr_commit`]'s git, once its commits are checked.
    async fn pr_commit_push(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        merge: Option<&str>,
        commit: &str,
        late: Option<&str>,
    ) -> Result<[String; 6]> {
        if !crate::pulls::task_branch_ok(branch) && !crate::repo_lessons::lessons_branch(branch) {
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
        let tip = match late {
            Some(late) => {
                let first = self.git(dir, &["rev-parse", &format!("{late}^1")]).await?;
                if first != commit {
                    bail!("the merge of the latest base doesn't build on the round's commit");
                }
                late
            }
            None => commit,
        };
        let target = format!("refs/heads/{branch}");
        let lease = format!("--force-with-lease={target}:{head}");
        let refspec = format!("{tip}:{target}");
        Ok(["push", "-q", "--no-verify", &lease, "origin", &refspec].map(str::to_owned))
    }

    /// Pushes `commit` to the repository as task branch `branch` (`p2p/...`) for the pull
    /// request a step opens (#2804): a merge of the base's latest commit into the branch's
    /// signed head. The push doesn't force, so it overwrites no other commit on the branch.
    pub(crate) async fn push_head(&self, repo: &Repo, branch: &str, commit: &str) -> Result<()> {
        if !crate::pulls::task_branch_ok(branch) {
            bail!("only branches agents' tasks made (p2p/...) are pushed from here");
        }
        let refspec = format!("{commit}:refs/heads/{branch}");
        self.push_refs(
            &repo.path,
            &["push", "-q", "--no-verify", "origin", &refspec],
        )
        .await
    }

    /// Pushes an empty commit on `head` of task branch `branch`, with `head`'s tree and
    /// `message`, while the branch is still at `head`: GitHub then sends the pull request a
    /// new event, which starts its CI again (#1367). It answers the new commit and, if it
    /// couldn't record that commit in the clone for a later resume of the step (as the
    /// local branch's head, with `record` as its note under `notes_ref`), why not.
    pub(crate) async fn push_empty_commit(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        message: &str,
        notes_ref: &str,
        record: &str,
    ) -> Result<(String, Option<String>)> {
        if !full_commit_id(head) {
            bail!("the pull request's head isn't a full commit ID");
        }
        let fetched = self.fetch_pr_branch(repo, branch).await?;
        if fetched != head {
            bail!("the branch moved on from `{}`", &head[..7]);
        }
        let dir = Some(repo.path.as_path());
        let tree = self
            .git(dir, &["rev-parse", "--verify", &format!("{head}^{{tree}}")])
            .await?;
        let name = format!("user.name={}", self.user);
        let email = format!("user.email={}@users.noreply.{}", self.user, self.host);
        let commit = self
            .git(
                dir,
                &[
                    "-c",
                    &name,
                    "-c",
                    &email,
                    "commit-tree",
                    &tree,
                    "-p",
                    head,
                    "-m",
                    message,
                ],
            )
            .await?;
        self.push_pr_commit(repo, branch, head, None, &commit, None)
            .await?;
        let notes = format!("--ref={notes_ref}");
        let refspec = format!("{commit}:refs/heads/{branch}");
        let recorded = async {
            self.git(
                dir,
                &[
                    "-c", &name, "-c", &email, "notes", &notes, "add", "-f", "-m", record, &commit,
                ],
            )
            .await?;
            self.git(
                dir,
                &[
                    "fetch",
                    "-q",
                    "--no-tags",
                    "--no-write-fetch-head",
                    ".",
                    &refspec,
                ],
            )
            .await
        }
        .await;
        Ok((commit, recorded.err().map(|error| format!("{error:#}"))))
    }

    /// How many empty commits that start CI again (#1367) end task branch `branch` at `head`
    /// in a row: each has its parent's tree, one parent, and `subject` as its message's first
    /// line. A pull request step reads back those it pushed before its agent restarted
    /// (#2898). The branch is fetched first when the clone doesn't have `head`.
    pub(crate) async fn ci_restart_commits(
        &self,
        repo: &Repo,
        branch: &str,
        head: &str,
        subject: &str,
    ) -> Result<u32> {
        if !full_commit_id(head) {
            bail!("the pull request's head isn't a full commit ID");
        }
        let dir = Some(repo.path.as_path());
        let object = format!("{head}^{{commit}}");
        if self.git(dir, &["cat-file", "-e", &object]).await.is_err() {
            self.fetch_pr_branch(repo, branch).await?;
        }
        // An owner's Run CI again adds to the step's own two: twenty is plenty to count.
        let log = self
            .git(
                dir,
                &[
                    "log",
                    "--first-parent",
                    "-n",
                    "21",
                    "--format=%H%x1f%T%x1f%P%x1f%s",
                    head,
                ],
            )
            .await?;
        let commits: Vec<Vec<&str>> = log
            .lines()
            .map(|line| line.split('\x1f').collect())
            .collect();
        let mut pushed = 0;
        for pair in commits.windows(2) {
            let (commit, parent) = (&pair[0], &pair[1]);
            let empty = commit.len() == 4
                && commit[3] == subject
                && Some(&commit[2]) == parent.first()
                && commit.get(1) == parent.get(1);
            if !empty {
                break;
            }
            pushed += 1;
        }
        Ok(pushed)
    }

    /// Notes in the clone that a pull request step queued its host's CI again on `head` for
    /// pull request `number` `times` times in a row (#1396): that leaves no commit, so a step
    /// whose agent restarted reads it back with [`Self::ci_queued`] (#2898). The note keeps a
    /// count for each pull request with this head, as its host queues each one's CI apart.
    pub(crate) async fn record_ci_queued(
        &self,
        repo: &Repo,
        head: &str,
        number: u64,
        times: u32,
    ) -> Result<()> {
        if !full_commit_id(head) {
            bail!("the pull request's head isn't a full commit ID");
        }
        let before =
            crate::worktree::read_note_under(&repo.path, crate::worktree::CI_QUEUED_REF, head)
                .await?;
        let note = ci_queued_note(before.as_deref().unwrap_or(""), number, times);
        self.note_in_clone(repo, crate::worktree::CI_QUEUED_REF, head, &note)
            .await
    }

    /// Puts `text` on `commit` of the clone as its note under `reference`, in place of the one
    /// it has. The note stays in the clone.
    pub(crate) async fn note_in_clone(
        &self,
        repo: &Repo,
        reference: &str,
        commit: &str,
        text: &str,
    ) -> Result<()> {
        if !full_commit_id(commit) {
            bail!("{commit:?} isn't a full commit ID");
        }
        let name = format!("user.name={}", self.user);
        let email = format!("user.email={}@users.noreply.{}", self.user, self.host);
        let notes = format!("--ref={reference}");
        self.git(
            Some(repo.path.as_path()),
            &[
                "-c", &name, "-c", &email, "notes", &notes, "add", "-f", "-m", text, commit,
            ],
        )
        .await
        .map(drop)
    }

    /// How many times in a row a pull request step queued its host's CI again on `head` for
    /// pull request `number`, as [`Self::record_ci_queued`] noted it; none if it noted none.
    pub(crate) async fn ci_queued(
        &self,
        repo: &Repo,
        head: &str,
        number: u64,
    ) -> Result<Option<u32>> {
        if !full_commit_id(head) {
            bail!("the pull request's head isn't a full commit ID");
        }
        let note =
            crate::worktree::read_note_under(&repo.path, crate::worktree::CI_QUEUED_REF, head)
                .await?;
        Ok(note.and_then(|note| ci_queued_of(&note, number)))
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
        let name = format!("user.name={}", self.user);
        let email = format!("user.email={}@users.noreply.{}", self.user, self.host);
        self.git(
            dir,
            &[
                "-c", &name, "-c", &email, "notes", "--ref", &published, "add", "-f", "-C",
                &record, &head,
            ],
        )
        .await?;
        self.push_refs(
            &repo.path,
            &["push", "-q", "origin", &format!("{published}:{notes}")],
        )
        .await
    }
}

/// Whether git's host refused the token of the git command that gave `out`. With no prompt, git
/// then says it can't ask for another user or password.
fn git_token_refused(out: &std::process::Output) -> bool {
    let said = String::from_utf8_lossy(&out.stderr);
    !out.status.success()
        && [
            "Authentication failed",
            "could not read Username",
            "could not read Password",
            "returned error: 401",
        ]
        .iter()
        .any(|refusal| said.contains(refusal))
}

/// Whether a fetch failed with `error` because another git in the same clone, such as the fetch
/// of a task that starts there, moved the ref it was updating or was writing it.
fn lost_ref_race(error: &anyhow::Error) -> bool {
    let said = format!("{error:#}");
    said.contains("cannot lock ref")
        && [
            "but expected",
            ".lock': File exists",
            "reference already exists",
        ]
        .iter()
        .any(|why| said.contains(why))
}

/// What `fetch` answers, run again after each of [`REF_RACE_DELAYS`] while it loses its ref to
/// another git ([`lost_ref_race`]).
async fn retry_ref_race<F, Fut>(mut fetch: F) -> Result<String>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<String>>,
{
    for millis in REF_RACE_DELAYS {
        match fetch().await {
            Err(error) if lost_ref_race(&error) => {
                tokio::time::sleep(std::time::Duration::from_millis(millis)).await;
            }
            done => return done,
        }
    }
    fetch().await
}

/// Runs git (`attempt`) with `args`, and runs it again after each refusal that passes
/// ([`push_retry_reason`]), first waiting each of `retry_delays` seconds in turn; without
/// `retry_delays`, it runs git once.
async fn retry_git<F, Fut>(args: &[&str], retry_delays: &[u64], mut attempt: F) -> Result<String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<std::process::Output>>,
{
    let mut delays = retry_delays.iter().copied();
    loop {
        let out = attempt().await?;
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
        tokio::time::sleep(retry_wait(secs)).await;
    }
}

/// Refusals of a push that waiting doesn't mend, in git's and GitHub's words.
const LASTING_PUSH_REFUSALS: [&str; 5] = [
    "non-fast-forward",
    "stale info",
    "protected branch",
    "permission denied",
    "hook declined",
];

/// GitHub's git service failing on its side, as `said`: its own fatal error (such as
/// `fatal error in commit_refs_rules`) or an Internal Server Error.
fn server_error(said: &str) -> Option<String> {
    let lower = said.to_ascii_lowercase();
    if let Some(at) = lower.find("fatal error in ") {
        return Some(said[at..].trim_end_matches(')').trim().to_owned());
    }
    lower
        .contains("internal server error")
        .then(|| "Internal Server Error".to_owned())
}

/// The reason in `line`, git's `! [remote rejected] src -> dst (reason)`. GitHub may end its
/// reason with a line break, so the reason can go on over the lines that follow, up to its
/// `)`: they are taken from `rest`.
fn rejection_reason<'a>(
    line: &str,
    rest: &mut std::iter::Peekable<impl Iterator<Item = &'a str>>,
) -> String {
    // A ref's name has no spaces, so its reason starts at the first " (".
    let Some((_, reason)) = line.split_once(" (") else {
        return String::new();
    };
    let mut reason = reason.to_owned();
    while !reason.ends_with(')') {
        let Some(next) = rest.next_if(|next| {
            !["!", "To ", "error:", "fatal:", "remote:", "hint:"]
                .iter()
                .any(|start| next.starts_with(start))
        }) else {
            break;
        };
        reason.push(' ');
        reason.push_str(next);
    }
    reason.trim_end_matches(')').trim().to_owned()
}

/// A short reason to retry a failed push. An explicit rejection takes precedence over
/// a transient-looking diagnostic elsewhere in git's output. Besides the failures that pass
/// for any call to GitHub ([`Said`]), a push tries again after any server error GitHub's git
/// service gives (such as `fatal error in commit_refs_rules`), in a rejection's reason or on
/// a line before it, and after a refusal it doesn't explain (`(failed)`).
fn push_retry_reason(stderr: &str) -> Option<String> {
    let mut failed = false;
    let mut explained = false;
    let mut server = false;
    let mut reason = None;
    let mut lines = stderr.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("! [remote rejected]") {
            let rejected = rejection_reason(line, &mut lines);
            if rejected == "failed" {
                failed = true;
                continue;
            }
            if let Some(error) = server_error(&rejected) {
                reason.get_or_insert(error);
                continue;
            }
            let lasting = LASTING_PUSH_REFUSALS
                .iter()
                .any(|refusal| rejected.to_ascii_lowercase().contains(refusal));
            // Whatever reason GitHub gives after saying its git service failed passes too,
            // unless a `remote: error:` line explained it (a ruleset's GH013).
            if server && !lasting && !explained {
                continue;
            }
            return None;
        }
        if line.starts_with("! [rejected]") {
            return None;
        }
        if line.starts_with("To ")
            || line.starts_with("! [remote failure]")
            || line.starts_with("error: failed to push some refs")
        {
            continue;
        }
        let said = line
            .strip_prefix("fatal: unable to access '")
            .and_then(|line| line.split_once("': "))
            .map_or(line, |(_, detail)| detail);
        let detail = said.to_ascii_lowercase();
        if LASTING_PUSH_REFUSALS
            .iter()
            .any(|refusal| detail.contains(refusal))
        {
            return None;
        }
        let transient = match Said::of(&detail) {
            Said::Lasting => return None,
            Said::Passing(transient) => Some(transient.to_string()),
            Said::Nothing => match http_status(&detail) {
                Some(code @ 500..=599) => Some(format!("HTTP {code}")),
                _ => {
                    let error = server_error(said);
                    server |= error.is_some();
                    error
                }
            },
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

/// A head's CI-queues note (#2898): one `<pull request> <times>` line for each pull request
/// whose CI a step queued again on it.
fn ci_queued_lines(note: &str) -> impl Iterator<Item = (u64, u32)> + '_ {
    note.lines().filter_map(|line| {
        let (number, times) = line.trim().split_once(' ')?;
        Some((number.parse().ok()?, times.trim().parse().ok()?))
    })
}

/// `note` with pull request `number`'s count set to `times`, the others' kept.
fn ci_queued_note(note: &str, number: u64, times: u32) -> String {
    let mut counts: Vec<(u64, u32)> = ci_queued_lines(note)
        .filter(|(pull, _)| *pull != number)
        .collect();
    counts.push((number, times));
    counts.sort();
    counts
        .iter()
        .map(|(pull, times)| format!("{pull} {times}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Pull request `number`'s count in `note`, if it has one.
fn ci_queued_of(note: &str, number: u64) -> Option<u32> {
    ci_queued_lines(note).find_map(|(pull, times)| (pull == number).then_some(times))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #2898: two pull requests with the same head, such as two onto different base
    /// branches, each keep their own count of CI queued again in the head's note.
    #[test]
    fn each_pull_request_keeps_its_own_ci_queue_count_on_a_shared_head() {
        let note = ci_queued_note("", 7, 2);
        let note = ci_queued_note(&note, 9, 1);
        assert_eq!(ci_queued_of(&note, 7), Some(2));
        assert_eq!(ci_queued_of(&note, 9), Some(1));
        assert_eq!(ci_queued_of(&note, 8), None);
        let note = ci_queued_note(&note, 9, 2);
        assert_eq!(note, "7 2\n9 2");
        assert_eq!(ci_queued_of("2\n", 7), None, "a count with no pull request");
    }

    /// Issue #2523: git run with an account's token (a clone's fast-forward, a push) runs none
    /// of the clone's hooks, where plain git in the same clone runs them.
    #[tokio::test]
    async fn git_with_the_accounts_token_runs_no_repository_hook() {
        let (repo, marks) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let dir = repo.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "--no-verify", "-m", "start"]);
        git(&["tag", "base"]);
        git(&["checkout", "-q", "-b", "next"]);
        std::fs::write(dir.join("a.txt"), "b\n").unwrap();
        git(&["commit", "-q", "--no-verify", "-am", "next"]);
        git(&["checkout", "-q", "-b", "work", "base"]);
        let mark = marks.path().join("post-merge-ran");
        let hook = dir.join(".git").join("hooks").join("post-merge");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let mark_arg = mark.to_string_lossy().replace('\\', "/");
        std::fs::write(&hook, format!("#!/bin/sh\necho ran > '{mark_arg}'\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "not-for-hooks".into(),
        };

        creds
            .git(Some(dir), &["merge", "-q", "--ff-only", "next"])
            .await
            .unwrap();
        assert!(!mark.exists(), "the clone's post-merge hook ran");

        // Plain git runs it, so it would run if the token's git didn't turn hooks off.
        git(&["reset", "-q", "--hard", "base"]);
        let hooks = format!("core.hooksPath={}", hook.parent().unwrap().display());
        git(&["-c", &hooks, "merge", "-q", "--ff-only", "next"]);
        assert!(mark.exists(), "plain git didn't run the post-merge hook");
    }

    /// Issue #4770: GitHub was asked to merge main into a pull request's head. The new head is that
    /// merge only if it holds what git's own merge of a commit of main does: someone can push a
    /// merge on the same head meanwhile, of another branch or with more in it.
    #[tokio::test]
    async fn only_a_clean_merge_of_the_base_branch_is_githubs_update() {
        let folder = tempfile::tempdir().unwrap();
        let (origin, clone) = (folder.path().join("origin"), folder.path().join("clone"));
        std::fs::create_dir(&origin).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&origin)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        // A commit on `on` with `files` changed, and with `merged` as its second parent if any.
        let commit = |on: &str, merged: Option<&str>, files: &[(&str, &str)]| {
            git(&["checkout", "-q", "--detach", on]);
            if let Some(merged) = merged {
                git(&[
                    "merge",
                    "-q",
                    "--no-ff",
                    "--no-commit",
                    "-s",
                    "ours",
                    merged,
                ]);
            }
            for (name, content) in files {
                std::fs::write(origin.join(name), content).unwrap();
            }
            git(&["add", "-A"]);
            git(&["commit", "-q", "--no-verify", "-m", "work"]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "start"]);
        let start = git(&["rev-parse", "HEAD"]);
        let from = commit(&start, None, &[("step.txt", "step")]);
        let older = commit(&start, None, &[("main.txt", "one")]);
        let main = commit(&older, None, &[("main.txt", "two")]);
        let other = commit(&start, None, &[("other.txt", "other")]);
        let clashing = commit(&start, None, &[("main.txt", "mine")]);
        git(&["branch", "trunk", &main]);
        let [origin_path, clone_path] = [&origin, &clone].map(|path| path.to_str().unwrap());
        git(&["clone", "-q", origin_path, clone_path]);
        let repo = Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.clone(),
            branch: "trunk".into(),
        };
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "t0k3n".into(),
        };
        // Of `head`, which merged `merged` into `from`, once the step's branch is at `tip`.
        let passes = async |from: &str, merged: &str, head: &str, tip: &str| {
            git(&["branch", "-f", "step", tip]);
            let updated = UpdatedHead {
                head: head.to_owned(),
                merged: merged.to_owned(),
                branch: "step".into(),
                base: "trunk".into(),
            };
            creds.only_merged_base(&repo, from, &updated).await.unwrap()
        };
        let clean = commit(&from, Some(&main), &[("main.txt", "two")]);
        assert!(passes(&from, &main, &clean, &clean).await);
        let behind = commit(&from, Some(&older), &[("main.txt", "one")]);
        assert!(passes(&from, &older, &behind, &behind).await, "main moved");
        let of_other = commit(&from, Some(&other), &[("other.txt", "other")]);
        assert!(!passes(&from, &other, &of_other, &of_other).await);
        let more = [("main.txt", "two"), ("step.txt", "more")];
        let edited = commit(&from, Some(&main), &more);
        assert!(!passes(&from, &main, &edited, &edited).await);
        let resolved = commit(&clashing, Some(&main), &[("main.txt", "two")]);
        assert!(!passes(&clashing, &main, &resolved, &resolved).await);
        assert!(!passes(&from, &main, &clean, &edited).await, "pushed since");
    }

    /// A fetch that loses its ref to another git in the clone is run again, a bounded number of
    /// times. One that fails for another reason isn't.
    #[tokio::test(start_paused = true)]
    async fn a_fetch_that_loses_its_ref_to_another_git_is_tried_again() {
        let moved = "git fetch failed: error: cannot lock ref 'refs/remotes/origin/main': is at \
                     b26d9bdff69060b5a85ce4b51bc2664222827f86 but expected \
                     8f55de49f623df60cf5c3d7732c29fb47d4e8427";
        let held = "git fetch failed: error: cannot lock ref 'refs/remotes/origin/main': Unable \
                    to create '/c/.git/refs/remotes/origin/main.lock': File exists.";
        let folder = "git fetch failed: error: cannot lock ref 'refs/remotes/origin/a/b': \
                      'refs/remotes/origin/a' exists; cannot create 'refs/remotes/origin/a/b'";
        let gone = "git fetch failed: fatal: couldn't find remote ref refs/heads/main";
        // What the fetch fails with, how many times, how many times it runs and if it ends well.
        for (said, fails, runs, ok) in [
            (moved, 1, 2, true),
            (held, 2, 3, true),
            (moved, 9, 6, false),
            (folder, 1, 1, false),
            (gone, 1, 1, false),
        ] {
            let mut ran = 0;
            let done = retry_ref_race(|| {
                ran += 1;
                let failed = ran <= fails;
                async move {
                    if failed {
                        bail!("{said}");
                    }
                    Ok(String::new())
                }
            })
            .await;
            assert_eq!((ran, done.is_ok()), (runs, ok), "{said}");
        }
    }

    /// The fetches of a pull request's base and of a starting task's branch wait out another
    /// git that is writing the same ref of the clone.
    #[tokio::test]
    async fn a_clones_fetches_wait_out_another_git_that_writes_the_same_ref() {
        let folder = tempfile::tempdir().unwrap();
        let (origin, clone) = (folder.path().join("origin"), folder.path().join("clone"));
        std::fs::create_dir(&origin).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&origin)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false"])
                // The lock below is a file beside the ref's, which reftables don't have.
                .args(["-c", "init.defaultRefFormat=files"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let commit = || {
            git(&["commit", "-q", "--allow-empty", "-m", "work"]);
            git(&["rev-parse", "HEAD"])
        };
        git(&["init", "-q", "-b", "main"]);
        commit();
        let [origin_path, clone_path] = [&origin, &clone].map(|path| path.to_str().unwrap());
        git(&["clone", "-q", "--origin", "origin", origin_path, clone_path]);
        let repo = Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: clone.clone(),
            branch: "main".into(),
        };
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "t0k3n".into(),
        };
        let refs = clone.join(".git").join("refs").join("remotes");
        let lock = refs.join("origin").join("main.lock");
        let held = async || {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            std::fs::remove_file(&lock).unwrap();
        };

        let latest = commit();
        std::fs::write(&lock, "").unwrap();
        let (fetched, ()) = tokio::join!(creds.fetch_pr_branch(&repo, "main"), held());
        assert_eq!(fetched.unwrap(), latest);

        let latest = commit();
        std::fs::write(&lock, "").unwrap();
        let (fetched, ()) = tokio::join!(creds.fetched_branch_head(&repo), held());
        assert_eq!(fetched.unwrap(), latest);
    }

    /// A clone's history and its fast-forward to what was fetched need nothing of gh.
    #[tokio::test]
    async fn a_clone_is_read_and_fast_forwarded_when_gh_gives_no_token() {
        let folder = tempfile::tempdir().unwrap();
        let gh = crate::gh_auth::GhCli::with_program(folder.path().join("missing"), Vec::new())
            .with_locks(folder.path().join("locks"));
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: AccountToken::Gh(gh),
        };
        assert!(creds.token().await.is_err());
        let dir = folder.path().join("clone");
        std::fs::create_dir(&dir).unwrap();
        let git = async |args: &[&str]| creds.git(Some(&dir), args).await.unwrap();
        let commit = async |message: &str| {
            let author = ["-c", "user.name=t", "-c", "user.email=t@t"];
            let commit = ["-c", "commit.gpgsign=false", "commit", "-q"];
            let how = ["--allow-empty", "-m", message];
            git(&[&author[..], &commit[..], &how[..]].concat()).await
        };
        git(&["init", "-q"]).await;
        commit("start").await;
        git(&["branch", "base"]).await;
        commit("next").await;
        git(&["branch", "next"]).await;
        git(&["symbolic-ref", "HEAD", "refs/heads/base"]).await;

        git(&["merge", "-q", "--ff-only", "next"]).await;
        let log = git(&["log", "--format=%s"]).await;
        assert_eq!(log.lines().collect::<Vec<_>>(), ["next", "start"]);
    }

    /// A filter such as Git LFS's could fetch what it checks out as another account.
    #[tokio::test]
    async fn a_fast_forward_that_runs_a_filter_fails_when_gh_gives_no_token() {
        let folder = tempfile::tempdir().unwrap();
        let gh = crate::gh_auth::GhCli::with_program(folder.path().join("missing"), Vec::new())
            .with_locks(folder.path().join("locks"));
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: AccountToken::Gh(gh),
        };
        let dir = folder.path().join("clone");
        std::fs::create_dir(&dir).unwrap();
        let git = async |args: &[&str]| creds.git(Some(&dir), args).await.unwrap();
        let commit = async |files: &[(&str, &str)], branch: &str| {
            for (name, content) in files {
                std::fs::write(dir.join(name), content).unwrap();
            }
            git(&["add", "-A"]).await;
            let author = ["-c", "user.name=t", "-c", "user.email=t@t"];
            let commit = ["-c", "commit.gpgsign=false", "commit", "-q", "-m", branch];
            git(&[&author[..], &commit[..]].concat()).await;
            git(&["branch", branch]).await;
        };
        // What plain git does here is told apart by the filter, which marks what it checks out.
        let plain = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            let out = git.arg("-C").arg(&dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&["init", "-q"]).await;
        plain(&["config", "core.autocrlf", "false"]);
        plain(&["config", "filter.fetches.smudge", "echo fetched"]);
        commit(&[("a.txt", "a")], "start").await;
        commit(&[("a.txt", "b")], "text").await;
        let filtered = [(".gitattributes", "*.bin filter=fetches"), ("a.bin", "id")];
        commit(&filtered, "filtered").await;
        commit(&[("a.txt", "c")], "text-again").await;
        std::fs::create_dir(dir.join("sub")).unwrap();
        commit(&[("sub/b.txt", "id")], "nested").await;
        plain(&["checkout", "-q", "-B", "work", "start"]);

        let merge = async |to: &str| {
            let merge = ["merge", "-q", "--ff-only", to];
            creds.git(Some(&dir), &merge).await
        };
        // Git's checkout also reads a `.gitattributes` that isn't committed.
        let untracked = dir.join(".gitattributes");
        std::fs::write(&untracked, "a.txt filter=fetches").unwrap();
        let error = format!("{:#}", merge("text").await.unwrap_err());
        assert!(error.contains("running the GitHub CLI"), "{error}");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a");
        std::fs::remove_file(&untracked).unwrap();

        merge("text").await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "b");
        let error = format!("{:#}", merge("filtered").await.unwrap_err());
        assert!(error.contains("running the GitHub CLI"), "{error}");
        assert!(!dir.join("a.bin").exists(), "it was checked out");
        assert_eq!(git(&["log", "-1", "--format=%s"]).await, "text");

        // Past it, a fast-forward that leaves the filtered file alone goes on.
        plain(&["merge", "-q", "--ff-only", "filtered"]);
        let checked_out = std::fs::read_to_string(dir.join("a.bin")).unwrap();
        assert_eq!(checked_out.trim(), "fetched");
        merge("text-again").await.unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "c");

        // One that isn't committed counts in a folder below too, where plain git runs its filter.
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/.gitattributes"), "*.txt filter=fetches").unwrap();
        let error = format!("{:#}", merge("nested").await.unwrap_err());
        assert!(error.contains("running the GitHub CLI"), "{error}");
        assert!(!dir.join("sub/b.txt").exists(), "it was checked out");
        plain(&["merge", "-q", "--ff-only", "nested"]);
        let checked_out = std::fs::read_to_string(dir.join("sub/b.txt")).unwrap();
        assert_eq!(checked_out.trim(), "fetched");
    }

    /// A fake git host on this machine that refuses every request, and a machine whose git has
    /// credential helpers in its system and global configuration (temporary files), for every
    /// host and for this one's own address.
    struct RefusingHost {
        creds: GithubCredentials,
        files: tempfile::TempDir,
        requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl RefusingHost {
        /// The host answers every request with `status` and the words `said`.
        async fn start(status: &'static str, said: &'static str) -> Self {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let host = listener.local_addr().unwrap().to_string();
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = std::sync::Arc::clone(&requests);
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        match stream.read_u8().await {
                            Ok(byte) => request.push(byte),
                            Err(_) => break,
                        }
                    }
                    if request.is_empty() {
                        continue;
                    }
                    let request = String::from_utf8_lossy(&request).into_owned();
                    seen.lock().unwrap().push(request);
                    let answer = format!(
                        "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"GitHub\"\r\n\
                         Content-Type: text/plain\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{said}",
                        said.len()
                    );
                    let _ = stream.write_all(answer.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });

            let files = tempfile::tempdir().unwrap();
            let shell_path =
                |name: &str| files.path().join(name).to_string_lossy().replace('\\', "/");
            // A helper like Git Credential Manager: git sends the `credential` it gives in an
            // Authorization header of its own. An older git takes the user name and password.
            let script = format!(
                "echo \"$1\" >> '{}'\ncat > /dev/null\n[ \"$1\" = get ] || exit 0\n\
                 echo 'capability[]=authtype'\necho authtype=Basic\necho credential=c3RvcmVk\n\
                 echo username=stored\necho password=stored\n",
                shell_path("helper-calls")
            );
            std::fs::write(files.path().join("helper.sh"), script).unwrap();
            let helper = format!("helper = \"!sh '{}'\"\n", shell_path("helper.sh"));
            let config = format!("[credential]\n{helper}[credential \"http://{host}\"]\n{helper}");
            for name in ["system", "global"] {
                std::fs::write(files.path().join(name), &config).unwrap();
            }
            let started = Self {
                creds: GithubCredentials {
                    user: "octo".into(),
                    host,
                    token: "refused-t0k3n".into(),
                },
                files,
                requests,
            };
            for args in [
                &["init", "-q"][..],
                &["commit", "-q", "--allow-empty", "-m", "start"],
            ] {
                let mut cmd = Command::new("git");
                cmd.arg("-C").arg(started.files.path());
                cmd.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
                let out = started.on_machine(cmd.args(args)).output().await.unwrap();
                assert!(out.status.success(), "git {args:?}: {out:?}");
            }
            started
        }

        /// Gives `cmd` the fake machine's git configuration instead of this one's, and the
        /// token's setting for http, as the host has no certificate.
        fn on_machine<'a>(&self, cmd: &'a mut Command) -> &'a mut Command {
            let https = format!("https://{}/", self.creds.host);
            let http = format!("http://{}/", self.creds.host);
            let settings: Vec<_> = cmd
                .as_std()
                .get_envs()
                .filter_map(|(name, value)| Some((name.to_owned(), value?.to_str()?)))
                .filter(|(_, value)| value.contains(&https))
                .map(|(name, value)| (name, value.replace(&https, &http)))
                .collect();
            cmd.envs(settings)
                .env("GIT_CONFIG_SYSTEM", self.files.path().join("system"))
                .env("GIT_CONFIG_GLOBAL", self.files.path().join("global"))
                .env("NO_PROXY", "127.0.0.1")
                .env("no_proxy", "127.0.0.1")
        }

        fn url(&self) -> String {
            format!("http://{}/acme/app.git", self.creds.host)
        }

        fn helper_calls(&self) -> String {
            std::fs::read_to_string(self.files.path().join("helper-calls")).unwrap_or_default()
        }

        /// Pushes and fetches as the agent does: what each failed with. Every request had one
        /// Authorization header, the token's, and git asked no credential helper.
        async fn refusals(&self) -> [String; 2] {
            let (dir, url) = (self.files.path(), self.url());
            let token = self.creds.token().await.unwrap();
            let mut errors = Vec::new();
            for args in [
                ["push", "-q", &url, "HEAD:refs/heads/main"],
                ["fetch", "-q", &url, "main"],
            ] {
                let failed = retry_git(&args, PUSH_RETRY_DELAYS, || {
                    let mut cmd = git_command(Some(dir), &args, self.creds.git_env_with(&token));
                    self.on_machine(&mut cmd);
                    self.creds.git_output(cmd, &token)
                })
                .await;
                errors.push(format!("{:#}", failed.unwrap_err()));
            }
            let requests = self.requests.lock().unwrap().clone();
            assert_eq!(requests.len(), 2, "one for each command: {requests:?}");
            let sent = format!("basic {}", basic(&token));
            for request in &requests {
                assert_eq!(authorizations(request), [sent.as_str()], "{request}");
            }
            assert_eq!(self.helper_calls(), "", "git asked a credential helper");
            for error in &errors {
                assert!(!error.contains("Duplicate header"), "{error}");
                assert!(!error.contains(&token), "{error}");
                assert!(!error.contains(&basic(&token)), "{error}");
            }
            errors.try_into().unwrap()
        }
    }

    /// The value of each Authorization header of `request`.
    fn authorizations(request: &str) -> Vec<&str> {
        request
            .lines()
            .filter_map(|line| line.split_once(": "))
            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map(|(_, value)| value)
            .collect()
    }

    /// Issue #4604: the host answers 401 to the token, on a machine with credential helpers.
    #[tokio::test]
    async fn a_token_the_host_answers_401_fails_as_refused_and_asks_no_credential_helper() {
        let host = RefusingHost::start("401 Unauthorized", "Invalid username or token.").await;
        let refused = format!("{} refused the token (401): ", host.creds.host);
        let [push, fetch] = host.refusals().await;
        assert!(
            push.starts_with(&format!("git push failed: {refused}")),
            "{push}"
        );
        assert!(
            fetch.starts_with(&format!("git fetch failed: {refused}")),
            "{fetch}"
        );

        // With the helpers left on, as a plugin's clone leaves them, git does ask them here.
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(host.files.path());
        cmd.args(["ls-remote", &host.url()]);
        let token = host.creds.token().await.unwrap();
        cmd.envs(host.creds.plugin_git_env(&token));
        let out = host.on_machine(&mut cmd).output().await.unwrap();
        assert!(!out.status.success(), "{out:?}");
        assert!(host.helper_calls().contains("get"), "{out:?}");
    }

    /// Issue #4604: the host answers 403 to the token, and its own words stay in the error.
    #[tokio::test]
    async fn a_token_the_host_answers_403_fails_with_the_hosts_words_and_asks_no_credential_helper()
    {
        let said = "Write access to repository not granted.";
        let host = RefusingHost::start("403 Forbidden", said).await;
        for error in host.refusals().await {
            assert!(error.contains(&format!("remote: {said}")), "{error}");
            assert!(error.contains("error: 403"), "{error}");
        }
    }

    /// Only the token's own host can have refused it, and git's words never show the token.
    #[test]
    fn a_git_failure_blames_the_token_only_for_its_own_host_and_never_shows_it() {
        let creds = GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "t0k3n".into(),
        };
        for said in [
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "fatal: could not read Password for 'https://octo@GitHub.com': terminal prompts disabled",
            "remote: Invalid username or token.\n\
             fatal: Authentication failed for 'https://github.com/acme/app.git/'",
        ] {
            assert_eq!(
                creds.git_failure("t0k3n", said),
                format!("github.com refused the token (401): {said}")
            );
        }
        let other =
            "fatal: could not read Username for 'https://example.com': terminal prompts disabled";
        assert_eq!(creds.git_failure("t0k3n", other), other);
        let traced = format!("Authorization: basic {}\nurl t0k3n", basic("t0k3n"));
        assert_eq!(
            creds.git_failure("t0k3n", &traced),
            "Authorization: basic [REDACTED]\nurl [REDACTED]"
        );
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
            (
                "fatal: unable to access 'origin': SSL connection timeout",
                "TLS handshake timeout",
            ),
            (
                "fatal: unable to access 'origin': Failed to connect to github.com port 443: \
                 Connection refused",
                "connection refused",
            ),
            (
                "fatal: unable to access 'origin': Could not resolve host: github.com",
                "host name didn't resolve",
            ),
            (
                "remote: You have exceeded a secondary rate limit (HTTP 403)",
                "secondary rate limit",
            ),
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
            "fatal: unable to access 'connection reset': SSL certificate problem: unable to get \
             local issuer certificate",
            "fatal: Authentication failed for 'https://github.com/acme/app.git/'",
            "error: failed to push some refs to 'origin'",
            "",
        ] {
            assert_eq!(push_retry_reason(stderr), None, "{stderr}");
        }
        for detail in [
            "remote: error: GH006: Protected branch update failed for refs/heads/main.",
            "remote: Permission denied",
            "remote: Permission to acme/app.git denied to mona.",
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

    /// What git said when GitHub failed on its side as plan 1353's step pushed (#2006): the
    /// reason ends with a line break, so its `)` stands alone on the next line.
    const COMMIT_REFS_RULES: &str = concat!(
        "remote: fatal error in commit_refs_rules\n",
        "To https://github.com/mcbelton/proofkin.git\n",
        " ! [remote rejected]   p2p/boss/2062-1796945293 -> p2p/boss/2062-1796945293 ",
        "(fatal error in commit_refs_rules\n",
        ")\n",
        "error: failed to push some refs to 'https://github.com/mcbelton/proofkin.git'\n",
    );

    fn exit(code: u8) -> std::process::ExitStatus {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(i32::from(code) << 8)
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            std::process::ExitStatus::from_raw(u32::from(code))
        }
    }

    /// Pushes with a fake git that fails with each of `refusals` in turn, then succeeds: what
    /// the push answers, how many times git ran, and what the step's card was told.
    async fn push_through(refusals: &[&str]) -> (Result<String>, usize, Vec<String>) {
        let runs = std::sync::Mutex::new(0);
        let notes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let noted = std::sync::Arc::clone(&notes);
        let report: Box<dyn Fn(String) + Send + Sync> =
            Box::new(move |note| noted.lock().unwrap().push(note));
        let pushed = PUSH_PROGRESS.scope(
            report,
            retry_git(&["push"], PUSH_RETRY_DELAYS, || {
                let mut run = runs.lock().unwrap();
                let out = match refusals.get(*run) {
                    Some(stderr) => std::process::Output {
                        status: exit(1),
                        stdout: Vec::new(),
                        stderr: stderr.as_bytes().to_vec(),
                    },
                    None => std::process::Output {
                        status: exit(0),
                        stdout: b"pushed".to_vec(),
                        stderr: Vec::new(),
                    },
                };
                *run += 1;
                async move { Ok(out) }
            }),
        );
        let answer = pushed.await;
        let runs = *runs.lock().unwrap();
        let notes = notes.lock().unwrap().clone();
        (answer, runs, notes)
    }

    /// GitHub's internal error, as in #2006, passes: the push is tried again after the same
    /// wait as other refusals that pass, and goes through on the next try. One that lasts
    /// through every wait fails with git's words, as other refusals that pass do.
    #[tokio::test(start_paused = true)]
    async fn a_push_github_rejects_with_an_internal_error_is_tried_again_and_goes_through() {
        assert_eq!(
            push_retry_reason(COMMIT_REFS_RULES).as_deref(),
            Some("fatal error in commit_refs_rules"),
        );
        let (answer, runs, notes) = push_through(&[COMMIT_REFS_RULES]).await;
        assert_eq!(answer.unwrap(), "pushed");
        assert_eq!(runs, 2);
        assert_eq!(
            notes,
            ["GitHub refused the push (fatal error in commit_refs_rules); trying again in 5 s"],
        );

        let (answer, runs, notes) = push_through(&[COMMIT_REFS_RULES; 4]).await;
        assert_eq!(runs, 4);
        assert_eq!(notes.len(), 3);
        let refused = answer.unwrap_err().downcast::<PushRefused>().unwrap();
        assert_eq!(refused.reason, "fatal error in commit_refs_rules");
        assert_eq!(refused.stderr, COMMIT_REFS_RULES.trim());
    }

    /// The reason of a remote rejection is read whole when it wraps onto the next lines, and
    /// GitHub's internal error is read in the reason or in the `remote:` line before it.
    #[test]
    fn a_remote_rejections_reason_is_read_when_it_wraps_onto_the_next_line() {
        let mut rest = [")", "error: failed to push some refs to 'origin'"]
            .into_iter()
            .peekable();
        assert_eq!(
            rejection_reason(
                "! [remote rejected] src -> dst (fatal error in commit_refs_rules",
                &mut rest,
            ),
            "fatal error in commit_refs_rules",
        );
        assert_eq!(
            rest.next(),
            Some("error: failed to push some refs to 'origin'")
        );
        for (stderr, reason) in [
            (
                " ! [remote rejected] src -> dst (fatal error in commit_refs_rules\n)",
                "fatal error in commit_refs_rules",
            ),
            (
                " ! [remote rejected] src -> dst (Internal Server\nError)",
                "Internal Server Error",
            ),
            (
                " ! [remote rejected] src -> dst (Internal Server Error)",
                "Internal Server Error",
            ),
            (
                "remote: fatal error in commit_refs_rules\n ! [remote rejected] src -> dst (failed)",
                "fatal error in commit_refs_rules",
            ),
            (
                "remote: fatal error in commit_refs_rules\n ! [remote rejected] src -> dst \
                 (failed to update ref)",
                "fatal error in commit_refs_rules",
            ),
        ] {
            assert_eq!(
                push_retry_reason(stderr).as_deref(),
                Some(reason),
                "{stderr}"
            );
        }
    }

    /// Refusals that waiting doesn't mend still fail at once, after one try, whether their
    /// reason wraps or GitHub's internal error was said before them.
    #[tokio::test(start_paused = true)]
    async fn lasting_push_refusals_are_not_tried_again_even_after_an_internal_error() {
        for rejected in [
            " ! [remote rejected] src -> dst (protected branch hook declined)",
            " ! [remote rejected] src -> dst (pre-receive hook declined)",
            " ! [remote rejected] src -> dst (pre-receive hook\ndeclined)",
            " ! [remote rejected] src -> dst (permission denied)",
            " ! [rejected] src -> dst (non-fast-forward)",
            " ! [rejected] src -> dst (stale info)",
            "remote: error: GH013: Repository rule violations found for refs/heads/dst.\n \
             ! [remote rejected] src -> dst (push declined due to repository rule violations)",
        ] {
            for stderr in [
                rejected.to_owned(),
                format!("remote: fatal error in commit_refs_rules\n{rejected}"),
                format!("remote: Internal Server Error\n{rejected}"),
                format!(
                    "{rejected}\n ! [remote rejected] a -> b (fatal error in commit_refs_rules\n)"
                ),
            ] {
                assert_eq!(push_retry_reason(&stderr), None, "{stderr}");
                let (answer, runs, notes) = push_through(&[stderr.as_str()]).await;
                assert!(answer.is_err(), "{stderr}");
                assert_eq!(runs, 1, "{stderr}");
                assert!(notes.is_empty(), "{stderr}");
            }
        }
    }
}
