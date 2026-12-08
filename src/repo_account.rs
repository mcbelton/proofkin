//! The account a connected repository uses (Connect a repository, #1396). GitHub first:
//!
//! - [`RepoAccount::GhAuth`]: an account the GitHub CLI signed in (`gh auth login`). gh
//!   keeps its token; Proofkin asks gh for it (`gh auth token`) each time it uses it.
//! - [`RepoAccount::GithubToken`]: a token the user gives, kept in the OS credential store
//!   ([`OsCredentialStore`]) under [`token_key`], never in a file of the profile.
//!
//! Which repository uses which account is kept in the profile's `repo-accounts.json`, which
//! holds no secrets. [`connect`] checks that the account can reach the repository before it
//! keeps anything, and [`account_for`] checks again before a kept account is used; both say
//! what is wrong when it can't. A token reaches the CLI in its environment, never on its
//! command line.
//!
//! Azure DevOps (part 2) adds two variants to [`RepoAccount`], `az login` and an Azure DevOps
//! token, each with its own way to get a token ([`token`]) and to reach the repository
//! ([`Cli`] runs `az` as it runs `gh`). The credential store, the accounts file,
//! [`connect`] and [`disconnect`] stay as they are.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::profile::{INHERITED_CREDENTIAL_VARS, Profile};
use crate::repo_access::RepoPermission;

/// The profile's file of which repository uses which account (no secrets).
pub const ACCOUNTS_FILE: &str = "repo-accounts.json";

const MAX_TOKEN_CHARS: usize = 4096;
const MAX_REASON_CHARS: usize = 300;

/// A repository on a host: `github.com` and `owner/repo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRef {
    pub host: String,
    pub slug: String,
}

impl RepoRef {
    /// From `owner/repo`, `host/owner/repo` or an https URL; on `github.com` by default.
    pub fn parse(input: &str) -> Result<Self> {
        let (host, slug) = crate::github::parse_repo(input, crate::github::default_host())?;
        if !crate::github::valid_repo_slug(&slug) {
            bail!("{input:?} is not a GitHub repository (owner/repo)");
        }
        Ok(Self { host, slug })
    }
}

impl fmt::Display for RepoRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.host, self.slug)
    }
}

/// The account a connected repository uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RepoAccount {
    /// An account the GitHub CLI signed in on the repository's host (`gh auth login`).
    GhAuth { user: String },
    /// A GitHub token kept in the OS credential store under [`token_key`].
    GithubToken,
}

impl RepoAccount {
    /// Whether its token is kept in the credential store.
    fn keeps_token(&self) -> bool {
        matches!(self, Self::GithubToken)
    }

    fn describe(&self, repo: &RepoRef) -> String {
        match self {
            Self::GhAuth { user } => format!("gh auth account {user} on {}", repo.host),
            Self::GithubToken => format!("the token for {repo}"),
        }
    }

    fn validate(&self) -> Result<()> {
        if let Self::GhAuth { user } = self {
            let ok = !user.is_empty()
                && user.len() <= 100
                && !user.starts_with('-')
                && user
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
            if !ok {
                bail!("{user:?} isn't a GitHub login");
            }
        }
        Ok(())
    }
}

/// Where the token of a [`RepoAccount::GithubToken`] for `repo` is kept.
pub fn token_key(repo: &RepoRef) -> String {
    format!("repo-token/{}/{}", repo.host, repo.slug)
}

/// A repository and the account it uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connected {
    #[serde(flatten)]
    pub repo: RepoRef,
    pub account: RepoAccount,
}

/// The profile's `repo-accounts.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoAccounts {
    #[serde(default)]
    pub accounts: Vec<Connected>,
}

impl RepoAccounts {
    pub fn path(profile_dir: &Path) -> PathBuf {
        profile_dir.join(ACCOUNTS_FILE)
    }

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

    pub fn get(&self, repo: &RepoRef) -> Option<&RepoAccount> {
        self.accounts
            .iter()
            .find(|c| &c.repo == repo)
            .map(|c| &c.account)
    }

    /// Changes the file under its lock.
    fn update<T>(profile_dir: &Path, change: impl FnOnce(&mut Self) -> T) -> Result<T> {
        let path = Self::path(profile_dir);
        let _lock = crate::store::FileLock::acquire(&path)?;
        let mut accounts = Self::load(profile_dir)?;
        let out = change(&mut accounts);
        crate::store::write_atomic(&path, &serde_json::to_vec_pretty(&accounts)?)?;
        Ok(out)
    }

    /// Sets `repo`'s account, returning the one it had.
    fn set(&mut self, repo: &RepoRef, account: RepoAccount) -> Option<RepoAccount> {
        match self.accounts.iter_mut().find(|c| &c.repo == repo) {
            Some(c) => Some(std::mem::replace(&mut c.account, account)),
            None => {
                self.accounts.push(Connected {
                    repo: repo.clone(),
                    account,
                });
                None
            }
        }
    }

    fn remove(&mut self, repo: &RepoRef) -> Option<RepoAccount> {
        let at = self.accounts.iter().position(|c| &c.repo == repo)?;
        Some(self.accounts.remove(at).account)
    }
}

/// Where repository tokens are kept: the OS credential store ([`OsCredentialStore`]), and
/// in tests a fake.
pub trait CredentialStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&self, key: &str, secret: &str) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

/// The OS credential store (Windows Credential Manager, macOS Keychain, Linux Secret
/// Service), under the profile's service. It never falls back to files: a profile whose
/// secrets are kept in files can't keep a repository token, and uses gh auth instead.
pub struct OsCredentialStore {
    profile: Profile,
}

impl OsCredentialStore {
    pub fn new(profile: Profile) -> Self {
        Self { profile }
    }
}

impl CredentialStore for OsCredentialStore {
    fn get(&self, key: &str) -> Result<Option<String>> {
        self.profile.os_secret(key)
    }

    fn set(&self, key: &str, secret: &str) -> Result<()> {
        self.profile.set_os_secret(key, secret)
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.profile.delete_os_secret(key)
    }
}

/// The command line tool an account signs in with: the GitHub CLI (`PROOFKIN_GH`
/// overrides it, see [`crate::github::gh_program`]). Tests run a script in its place.
pub struct Cli {
    program: PathBuf,
    /// Arguments before the tool's own (tests run a script through its interpreter).
    prefix: Vec<String>,
}

impl Cli {
    pub fn gh() -> Self {
        Self::with_program(crate::github::gh_program(), Vec::new())
    }

    pub fn with_program(program: impl Into<PathBuf>, prefix: Vec<String>) -> Self {
        Self {
            program: program.into(),
            prefix,
        }
    }

    /// The tool with `args`, without the credentials this process inherited.
    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(&self.prefix)
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for var in INHERITED_CREDENTIAL_VARS {
            cmd.env_remove(var);
        }
        cmd
    }

    async fn run(&self, cmd: &mut tokio::process::Command) -> Result<Output> {
        cmd.output()
            .await
            .with_context(|| format!("running the GitHub CLI ({})", self.program.display()))
    }
}

/// How far an account reaches into a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Reach {
    pub permission: RepoPermission,
    pub private: bool,
}

/// A connected repository's account, checked: it reached the repository just now.
pub struct Checked {
    pub account: RepoAccount,
    pub reach: Reach,
    token: String,
}

impl Checked {
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl fmt::Debug for Checked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Checked")
            .field("account", &self.account)
            .field("reach", &self.reach)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Connects `repo` to `account`: checks that it can reach the repository (with `token` for
/// a token account; gh keeps a gh auth account's), then keeps the token in `store` and the
/// account in the profile's `repo-accounts.json`. Nothing is kept when the check fails.
pub async fn connect(
    profile_dir: &Path,
    repo: &RepoRef,
    account: RepoAccount,
    token: Option<&str>,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<Reach> {
    account.validate()?;
    let token = match (&account, token) {
        (RepoAccount::GhAuth { user }, None) => gh_auth_token(cli, &repo.host, user).await?,
        (RepoAccount::GhAuth { .. }, Some(_)) => {
            bail!("a gh auth account takes no token: gh keeps it")
        }
        (RepoAccount::GithubToken, Some(token)) => clean_token(token)?.to_owned(),
        (RepoAccount::GithubToken, None) => bail!("give the token for {repo}"),
    };
    let reach = reach(cli, repo, &account.describe(repo), &token).await?;
    let key = token_key(repo);
    if account.keeps_token() {
        store
            .set(&key, &token)
            .with_context(|| format!("saving the token for {repo}"))?;
    }
    let keeps_token = account.keeps_token();
    let before = RepoAccounts::update(profile_dir, |accounts| accounts.set(repo, account))?;
    if !keeps_token && before.as_ref().is_some_and(RepoAccount::keeps_token) {
        store
            .delete(&key)
            .with_context(|| format!("deleting the token {repo} used before"))?;
    }
    Ok(reach)
}

/// `repo`'s account, once it has reached the repository again: to call before using it.
pub async fn account_for(
    profile_dir: &Path,
    repo: &RepoRef,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<Checked> {
    let accounts = RepoAccounts::load(profile_dir)?;
    let account = accounts
        .get(repo)
        .with_context(|| format!("{repo} has no account; connect it first"))?
        .clone();
    let token = token(repo, &account, store, cli).await?;
    let reach = reach(cli, repo, &account.describe(repo), &token).await?;
    Ok(Checked {
        account,
        reach,
        token,
    })
}

/// Forgets `repo`'s account and deletes its token. Whether it had one.
pub fn disconnect(profile_dir: &Path, repo: &RepoRef, store: &dyn CredentialStore) -> Result<bool> {
    let before = RepoAccounts::update(profile_dir, |accounts| accounts.remove(repo))?;
    if before.as_ref().is_some_and(RepoAccount::keeps_token) {
        store
            .delete(&token_key(repo))
            .with_context(|| format!("deleting the token for {repo}"))?;
    }
    Ok(before.is_some())
}

/// The token `account` uses for `repo`.
pub async fn token(
    repo: &RepoRef,
    account: &RepoAccount,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<String> {
    match account {
        RepoAccount::GhAuth { user } => gh_auth_token(cli, &repo.host, user).await,
        RepoAccount::GithubToken => store.get(&token_key(repo))?.ok_or_else(|| {
            anyhow!(
                "no token for {repo} is in the OS credential store; connect it again with a new token"
            )
        }),
    }
}

async fn gh_auth_token(cli: &Cli, host: &str, user: &str) -> Result<String> {
    let out = cli
        .run(&mut cli.command(&["auth", "token", "--user", user, "--hostname", host]))
        .await?;
    let token = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || token.is_empty() {
        bail!(
            "gh has no token for {user} on {host} ({}); sign that account in with: gh auth login --hostname {host}",
            shorten(String::from_utf8_lossy(&out.stderr).trim())
        );
    }
    Ok(token)
}

/// A token as given, without the spaces around it.
fn clean_token(token: &str) -> Result<&str> {
    let token = token.trim();
    if token.is_empty() {
        bail!("the token is empty");
    }
    if token.len() > MAX_TOKEN_CHARS || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("that isn't a token: it is too long, or has spaces or line breaks in it");
    }
    Ok(token)
}

/// Asks GitHub for `repo` with `token`.
async fn reach(cli: &Cli, repo: &RepoRef, account: &str, token: &str) -> Result<Reach> {
    let endpoint = format!("repos/{}", repo.slug);
    let mut cmd = cli.command(&["api", "--hostname", &repo.host, &endpoint]);
    cmd.envs([
        ("GH_TOKEN", token),
        ("GH_ENTERPRISE_TOKEN", token),
        ("GH_HOST", repo.host.as_str()),
    ]);
    let out = cli.run(&mut cmd).await?;
    if !out.status.success() {
        return Err(unreachable(repo, account, &out));
    }
    let json: Value = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("reading GitHub's answer about {repo}"))?;
    let permissions = json.get("permissions");
    let has = |name: &str| {
        permissions
            .and_then(|p| p.get(name))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    // GitHub answered, so the account can read it even without a `permissions` field.
    let permission = if has("admin") || has("maintain") || has("push") {
        RepoPermission::Write
    } else {
        RepoPermission::Read
    };
    Ok(Reach {
        permission,
        private: json
            .get("private")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// What is wrong when `account` can't reach `repo`, from gh's failed `gh api`.
fn unreachable(repo: &RepoRef, account: &str, out: &Output) -> anyhow::Error {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let message = serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .and_then(|v| v.get("message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| stderr.trim().to_owned());
    let message = shorten(&message);
    match http_status(&stderr) {
        Some(401) => anyhow!(
            "GitHub refused {account} for {repo}: its token is wrong, expired or revoked ({message})"
        ),
        Some(403) => anyhow!(
            "{account} may not read {repo} ({message}); the token may need more permissions, or \
             the organization's approval (SSO)"
        ),
        Some(404) => anyhow!(
            "{account} can't see {repo}: the repository doesn't exist, or the account has no \
             access to it (a fine-grained token must include it)"
        ),
        _ => anyhow!("couldn't reach {repo} with {account}: {message}"),
    }
}

/// The HTTP status in gh's `gh: Not Found (HTTP 404)`.
fn http_status(stderr: &str) -> Option<u16> {
    let (_, rest) = stderr.rsplit_once("(HTTP ")?;
    rest.get(..3)?.parse().ok()
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_REASON_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct FakeStore(Mutex<BTreeMap<String, String>>);

    impl FakeStore {
        fn keys(&self) -> Vec<String> {
            self.0.lock().unwrap().keys().cloned().collect()
        }
    }

    impl CredentialStore for FakeStore {
        fn get(&self, key: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }

        fn set(&self, key: &str, secret: &str) -> Result<()> {
            self.0
                .lock()
                .unwrap()
                .insert(key.to_owned(), secret.to_owned());
            Ok(())
        }

        fn delete(&self, key: &str) -> Result<()> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    /// The tests' fake gh (`tests/fixtures/repo_account_gh.cjs`), logging to `log`.
    fn fake_gh(log: &Path) -> Cli {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("repo_account_gh.cjs");
        Cli::with_program(
            "node",
            vec![script.display().to_string(), log.display().to_string()],
        )
    }

    /// The fake gh's calls: its arguments, and the GH_TOKEN it got.
    fn calls(log: &Path) -> Vec<(Vec<String>, Option<String>)> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let call: Value = serde_json::from_str(line).unwrap();
                let args = call["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap().to_owned())
                    .collect();
                (args, call["token"].as_str().map(str::to_owned))
            })
            .collect()
    }

    /// Every file under `dir`, as text.
    fn all_text(dir: &Path) -> String {
        let mut text = String::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                text.push_str(&all_text(&path));
            } else {
                text.push_str(&String::from_utf8_lossy(&std::fs::read(&path).unwrap()));
            }
        }
        text
    }

    fn app() -> RepoRef {
        RepoRef::parse("octo/app").unwrap()
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| (*a).to_owned()).collect()
    }

    #[tokio::test]
    async fn a_token_is_saved_to_and_read_from_the_credential_store_and_never_to_the_profile_files()
    {
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&tmp.path().join("profiles"), "agent").unwrap();
        profile.save().unwrap();
        let (store, log) = (FakeStore::default(), tmp.path().join("gh.log"));
        let gh = fake_gh(&log);

        let reach = connect(
            &profile.dir,
            &app(),
            RepoAccount::GithubToken,
            Some(" ghp_fixture_token\n"),
            &store,
            &gh,
        )
        .await
        .unwrap();
        assert_eq!(reach.permission, RepoPermission::Write);
        assert_eq!(
            store.get("repo-token/github.com/octo/app").unwrap(),
            Some("ghp_fixture_token".to_owned())
        );

        let checked = account_for(&profile.dir, &app(), &store, &gh)
            .await
            .unwrap();
        assert_eq!(checked.account, RepoAccount::GithubToken);
        assert_eq!(checked.token(), "ghp_fixture_token");
        assert!(!format!("{checked:?}").contains("ghp_fixture_token"));

        let saved = all_text(&profile.dir);
        assert!(saved.contains("octo/app"), "{saved}");
        assert!(saved.contains("github-token"), "{saved}");
        assert!(!saved.contains("ghp_fixture_token"), "{saved}");
        // gh got the token in its environment, never on its command line.
        let calls = calls(&log);
        assert_eq!(calls.len(), 2);
        for (args, token) in &calls {
            assert_eq!(args, &["api", "--hostname", "github.com", "repos/octo/app"]);
            assert_eq!(token.as_deref(), Some("ghp_fixture_token"));
        }

        assert!(disconnect(&profile.dir, &app(), &store).unwrap());
        assert!(store.keys().is_empty());
        assert!(
            RepoAccounts::load(&profile.dir)
                .unwrap()
                .accounts
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_gh_auth_account_is_checked_with_gh_and_keeps_no_token() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, log) = (FakeStore::default(), tmp.path().join("gh.log"));
        let gh = fake_gh(&log);
        let octo = RepoAccount::GhAuth {
            user: "octo".into(),
        };

        let reach = connect(tmp.path(), &app(), octo.clone(), None, &store, &gh)
            .await
            .unwrap();
        assert_eq!(reach.permission, RepoPermission::Write);
        assert!(reach.private);
        assert!(store.keys().is_empty());
        assert_eq!(
            RepoAccounts::load(tmp.path()).unwrap().get(&app()),
            Some(&octo)
        );
        // gh's own token is asked for without the token this process inherited.
        assert_eq!(
            calls(&log),
            vec![
                (
                    strings(&[
                        "auth",
                        "token",
                        "--user",
                        "octo",
                        "--hostname",
                        "github.com"
                    ]),
                    None,
                ),
                (
                    strings(&["api", "--hostname", "github.com", "repos/octo/app"]),
                    Some("gh-octo-token".to_owned()),
                ),
            ]
        );
        let checked = account_for(tmp.path(), &app(), &store, &gh).await.unwrap();
        assert_eq!(checked.token(), "gh-octo-token");

        let nobody = RepoAccount::GhAuth {
            user: "nobody".into(),
        };
        let err = connect(tmp.path(), &app(), nobody, None, &store, &gh)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("gh has no token for nobody on github.com"),
            "{err}"
        );
        assert!(err.contains("gh auth login --hostname github.com"), "{err}");
        assert_eq!(
            RepoAccounts::load(tmp.path()).unwrap().get(&app()),
            Some(&octo)
        );
    }

    #[tokio::test]
    async fn an_account_that_cannot_reach_the_repository_says_why_and_nothing_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let (store, log) = (FakeStore::default(), tmp.path().join("gh.log"));
        let gh = fake_gh(&log);
        let try_token = |repo: &'static str, token: &'static str| {
            let (store, gh, dir) = (&store, &gh, tmp.path());
            async move {
                let repo = RepoRef::parse(repo).unwrap();
                connect(dir, &repo, RepoAccount::GithubToken, Some(token), store, gh).await
            }
        };

        let wrong = try_token("octo/app", "ghp_revoked").await.unwrap_err();
        let wrong = wrong.to_string();
        assert!(wrong.contains("wrong, expired or revoked"), "{wrong}");
        assert!(!wrong.contains("ghp_revoked"), "{wrong}");
        let missing = try_token("octo/gone", "ghp_fixture_token").await;
        let missing = missing.unwrap_err().to_string();
        assert!(
            missing.contains("can't see github.com/octo/gone: the repository doesn't exist"),
            "{missing}"
        );
        let spaced = try_token("octo/app", "ghp one").await.unwrap_err();
        assert!(
            spaced.to_string().contains("that isn't a token"),
            "{spaced}"
        );
        assert!(store.keys().is_empty());
        assert!(!RepoAccounts::path(tmp.path()).exists());

        // A token that can only read the repository reaches it, and says so.
        let reach = try_token("octo/app", "ghp_read_only").await.unwrap();
        assert_eq!(reach.permission, RepoPermission::Read);
    }

    #[test]
    fn the_os_credential_store_never_falls_back_to_the_profile_files() {
        // A profile outside the default profiles folder keeps its secrets in files.
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(tmp.path(), "agent").unwrap();
        let store = OsCredentialStore::new(profile.clone());
        let err = store.set(&token_key(&app()), "ghp_fixture_token");
        let err = format!("{:#}", err.unwrap_err());
        assert!(err.contains("not in the OS credential store"), "{err}");
        assert!(!profile.dir.join("secrets").exists());
    }
}
