//! git with the account's token: cloning linked repositories, keeping their clones in
//! sync with GitHub, and pushing task branches and their records, trying again when GitHub
//! refuses a push for a moment.

use super::*;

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

impl GithubCredentials {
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
        self.push_pr_commit(repo, branch, head, None, &commit)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
