//! The account a connected repository uses (Connect a repository, #1396). GitHub first:
//!
//! - [`RepoAccount::GhAuth`]: an account the GitHub CLI signed in (`gh auth login`). gh
//!   keeps its token; Proofkin asks gh for it (`gh auth token`) as it uses it.
//! - [`RepoAccount::GithubToken`]: a token the user gives, kept in the OS credential store
//!   ([`OsCredentialStore`]) under [`token_key`], never in a file of the profile.
//!
//! Which repository uses which account is kept in the profile's `repo-accounts.json`, which
//! holds no secrets. [`connect`] checks that the account can reach the repository before it
//! keeps anything, and [`account_for`] checks again before a kept account is used; both say
//! what is wrong when it can't. A token reaches the CLI in its environment, never on its
//! command line.
//!
//! Azure DevOps (part 2) adds two more, for repositories on Azure Repos ([`RepoHost`], picked
//! from the repository's remote):
//!
//! - [`RepoAccount::AzLogin`]: an account the Azure CLI signed in (`az login`). az keeps its
//!   sign-in; Proofkin asks az for an Azure DevOps token (`az account get-access-token`)
//!   each time it uses it.
//! - [`RepoAccount::AzureToken`]: an Azure DevOps personal access token, kept in the OS
//!   credential store as a GitHub token is. It reaches az in `AZURE_DEVOPS_EXT_PAT`.
//!
//! [`Cli`] runs `az` as it runs `gh`, and the reach check asks Azure Repos for the repository
//! (`az repos show`).

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::{AccountToken, GithubCredentials};
use crate::profile::{GithubAuth, INHERITED_CREDENTIAL_VARS, Profile};
use crate::repo_access::RepoPermission;

/// The profile's file of which repository uses which account (no secrets).
pub const ACCOUNTS_FILE: &str = "repo-accounts.json";

const MAX_TOKEN_CHARS: usize = 4096;
const MAX_REASON_CHARS: usize = 300;

/// The host Azure Repos' repositories are kept under: a [`RepoRef`] of one names it, whatever
/// form its remote takes.
pub const AZURE_HOST: &str = "dev.azure.com";

/// The resource Microsoft Entra tokens for Azure DevOps are for.
const AZURE_DEVOPS_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";

/// Where the Azure CLI's azure-devops extension reads a personal access token.
pub(crate) const AZURE_PAT_VAR: &str = "AZURE_DEVOPS_EXT_PAT";

/// The host a repository is on, which says which CLI reaches it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RepoHost {
    /// github.com or a GitHub Enterprise Server, through the GitHub CLI (`gh`).
    Github,
    /// Azure Repos (dev.azure.com, or an organization's visualstudio.com), through the
    /// Azure CLI (`az repos`).
    AzureRepos,
}

impl RepoHost {
    /// The host of a repository on `host`: `dev.azure.com`, `ssh.dev.azure.com` and any
    /// `visualstudio.com` host are Azure Repos', any other GitHub's.
    pub fn of_host(host: &str) -> Self {
        let host = host.trim().to_ascii_lowercase();
        if matches!(host.as_str(), "dev.azure.com" | "ssh.dev.azure.com")
            || host.ends_with(".visualstudio.com")
        {
            Self::AzureRepos
        } else {
            Self::Github
        }
    }

    /// The host of the repository at remote `url` (an https or ssh URL, or scp-like
    /// `user@host:path`); GitHub's when it names no host.
    pub fn of_remote(url: &str) -> Self {
        remote_host(url).map_or(Self::Github, |host| Self::of_host(&host))
    }
}

/// The host, in lower case, that remote `url` names, if it names one.
pub(crate) fn remote_host(url: &str) -> Option<String> {
    let url = url.trim();
    let authority = match url.split_once("://") {
        Some((_, rest)) => rest.split('/').next()?,
        None => {
            let (user_host, _) = url.split_once(':')?;
            if user_host.contains('/') || !user_host.contains('@') {
                return None;
            }
            user_host
        }
    };
    let host = authority.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// A repository on Azure Repos: its organization, project and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureRepo {
    pub organization: String,
    pub project: String,
    pub repository: String,
}

impl AzureRepo {
    /// The repository at remote or web `url`: `https://dev.azure.com/<org>/<project>/_git/<repo>`
    /// (maybe with a user before the host), `https://<org>.visualstudio.com/[DefaultCollection/]
    /// <project>/_git/<repo>`, `git@ssh.dev.azure.com:v3/<org>/<project>/<repo>` or
    /// `<org>@vs-ssh.visualstudio.com:v3/<org>/<project>/<repo>`. A page of the repository
    /// (`.../_git/<repo>/pullrequest/7`) names it too. A repository named as its project
    /// may leave the project out (`.../<org>/_git/<repo>`).
    pub fn parse_remote(url: &str) -> Result<Self> {
        let input = url.trim();
        let host = remote_host(input)
            .filter(|host| RepoHost::of_host(host) == RepoHost::AzureRepos)
            .with_context(|| format!("{input:?} isn't an Azure Repos URL"))?;
        let path = match input.split_once("://") {
            Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
            None => input.split_once(':').map_or("", |(_, path)| path),
        };
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let parts = path
            .split('/')
            .filter(|part| !part.is_empty())
            .map(percent_decode)
            .collect::<Option<Vec<String>>>()
            .with_context(|| format!("{input:?} isn't an Azure Repos URL"))?;
        let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
        let org_of_host = host.strip_suffix(".visualstudio.com");
        let (organization, project, repository) = match (host.as_str(), parts.as_slice()) {
            ("ssh.dev.azure.com" | "vs-ssh.visualstudio.com", ["v3", org, project, repo, ..]) => {
                (*org, *project, *repo)
            }
            ("dev.azure.com", [org, "_git", repo, ..]) => (*org, *repo, *repo),
            ("dev.azure.com", [org, project, "_git", repo, ..]) => (*org, *project, *repo),
            (_, ["DefaultCollection", project, "_git", repo, ..] | [project, "_git", repo, ..])
                if org_of_host.is_some() =>
            {
                (org_of_host.unwrap_or_default(), *project, *repo)
            }
            (_, ["_git", repo, ..]) if org_of_host.is_some() => {
                (org_of_host.unwrap_or_default(), *repo, *repo)
            }
            _ => bail!(
                "{input:?} isn't an Azure Repos repository's URL \
                 (https://dev.azure.com/<organization>/<project>/_git/<repository>)"
            ),
        };
        Self::new(organization, project, repository)
            .with_context(|| format!("{input:?} isn't an Azure Repos repository's URL"))
    }

    /// The repository a linked repository's host and slug (`<org>/<project>/<repo>`) name.
    pub fn of_linked(host: &str, slug: &str) -> Result<Self> {
        if RepoHost::of_host(host) != RepoHost::AzureRepos {
            bail!("{host} isn't Azure Repos");
        }
        match slug.split('/').collect::<Vec<_>>().as_slice() {
            [organization, project, repository] => Self::new(organization, project, repository),
            _ => {
                bail!("{slug:?} isn't an Azure Repos repository (organization/project/repository)")
            }
        }
    }

    fn new(organization: &str, project: &str, repository: &str) -> Result<Self> {
        let org_ok = !organization.is_empty()
            && organization.len() <= 50
            && !organization.starts_with('-')
            && organization
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-');
        if !org_ok {
            bail!("{organization:?} isn't an Azure DevOps organization");
        }
        for (what, name) in [("project", project), ("repository", repository)] {
            let ok = !name.trim().is_empty()
                && name.chars().count() <= 255
                && !matches!(name, "." | "..")
                && !name.starts_with(['-', ' ', '@'])
                && !name.ends_with(' ')
                && !name
                    .chars()
                    .any(|c| c.is_control() || "/\\:*?\"<>|#%@=&+;,{}[]~`$".contains(c));
            if !ok {
                bail!("{name:?} isn't an Azure DevOps {what} name");
            }
        }
        Ok(Self {
            organization: organization.to_owned(),
            project: project.to_owned(),
            repository: repository.to_owned(),
        })
    }

    /// `<org>/<project>/<repo>`: how a linked repository and a [`RepoRef`] name it.
    pub fn slug(&self) -> String {
        format!("{}/{}/{}", self.organization, self.project, self.repository)
    }

    /// The organization's URL, as `az --organization` takes it.
    pub fn organization_url(&self) -> String {
        format!("https://{AZURE_HOST}/{}", self.organization)
    }

    /// The repository's web and https clone URL.
    pub fn web_url(&self) -> String {
        format!(
            "{}/{}/_git/{}",
            self.organization_url(),
            percent_encode(&self.project),
            percent_encode(&self.repository)
        )
    }

    /// The web URL of its pull request `number`.
    pub fn pull_request_url(&self, number: u64) -> String {
        format!("{}/pullrequest/{number}", self.web_url())
    }

    /// Fails unless pull request `pr`, as Azure DevOps reports it (`az repos pr show`), is in
    /// this repository: of its organization, its project and its name, saying where it is
    /// instead. A pull request's ID is unique in its organization only, so another project's
    /// repository of the same name holds others (#2384). Azure DevOps names a pull request's
    /// repository and its project; the organization is compared where its URLs name one.
    pub fn holds_pull_request(&self, pr: &Value) -> Result<(), String> {
        let repository = &pr["repository"];
        let named = |value: &Value, ours: &str| {
            value
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case(ours))
        };
        let organization_of = |url: &Value| -> Option<String> {
            let url = url.as_str()?;
            let host = remote_host(url)?;
            if let Some(organization) = host.strip_suffix(".visualstudio.com") {
                return Some(organization.to_owned());
            }
            if host != AZURE_HOST {
                return Some(host);
            }
            let path = url.split_once("://")?.1.split_once('/')?.1;
            path.split('/').next().map(str::to_owned)
        };
        let urls = [&pr["url"], &repository["url"], &repository["webUrl"]];
        let mut organizations = urls.into_iter().filter_map(organization_of);
        if organizations.any(|organization| !organization.eq_ignore_ascii_case(&self.organization))
        {
            return Err("it is in another organization".to_owned());
        }
        if !named(&repository["project"]["name"], &self.project) {
            return Err("it is in another project".to_owned());
        }
        if !named(&repository["name"], &self.repository) {
            return Err("it is in another repository".to_owned());
        }
        Ok(())
    }

    /// The web URL of its project's Azure Pipelines pipeline `id`.
    pub fn pipeline_url(&self, id: u64) -> String {
        format!(
            "{}/{}/_build?definitionId={id}",
            self.organization_url(),
            percent_encode(&self.project)
        )
    }

    pub fn repo_ref(&self) -> RepoRef {
        RepoRef {
            host: AZURE_HOST.to_owned(),
            slug: self.slug(),
        }
    }
}

/// Whether `slug` names an Azure Repos repository (`<org>/<project>/<repo>`).
pub fn valid_azure_slug(slug: &str) -> bool {
    AzureRepo::of_linked(AZURE_HOST, slug).is_ok()
}

/// Checks that `organization` and `project` can name an Azure DevOps organization and one of
/// its projects, as a repository's are checked.
pub(crate) fn check_azure_project(organization: &str, project: &str) -> Result<()> {
    AzureRepo::new(organization, project, project).map(|_| ())
}

/// `text` with each byte but letters, digits and `-._~` as `%XX`.
pub(crate) fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `text` with its `%XX` escapes decoded; none when one isn't valid, or the text isn't UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A repository on a host: `github.com` and `owner/repo`, or [`AZURE_HOST`] and
/// `<org>/<project>/<repo>` for one on Azure Repos.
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

    /// The repository at remote `url`, on the host it names: Azure Repos' for a
    /// dev.azure.com or visualstudio.com URL (see [`AzureRepo::parse_remote`]), else GitHub's
    /// (see [`RepoRef::parse`]).
    pub fn from_remote(url: &str) -> Result<Self> {
        match RepoHost::of_remote(url) {
            RepoHost::AzureRepos => Ok(AzureRepo::parse_remote(url)?.repo_ref()),
            RepoHost::Github => Self::parse(url),
        }
    }

    pub fn host_kind(&self) -> RepoHost {
        RepoHost::of_host(&self.host)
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
    /// An account the Azure CLI signed in (`az login`), by its user name.
    AzLogin { user: String },
    /// An Azure DevOps personal access token kept in the OS credential store under
    /// [`token_key`].
    AzureToken,
}

impl RepoAccount {
    /// Whether its token is kept in the credential store.
    fn keeps_token(&self) -> bool {
        matches!(self, Self::GithubToken | Self::AzureToken)
    }

    /// The host whose repositories it reaches.
    pub fn host(&self) -> RepoHost {
        match self {
            Self::GhAuth { .. } | Self::GithubToken => RepoHost::Github,
            Self::AzLogin { .. } | Self::AzureToken => RepoHost::AzureRepos,
        }
    }

    /// Who git and the pull requests name: the account's login, or for a token the name its
    /// host gives a token's user.
    pub fn login(&self) -> String {
        match self {
            Self::GhAuth { user } | Self::AzLogin { user } => user.clone(),
            Self::GithubToken => "x-access-token".to_owned(),
            Self::AzureToken => "azure-devops-token".to_owned(),
        }
    }

    pub fn describe(&self, repo: &RepoRef) -> String {
        match self {
            Self::GhAuth { user } => format!("gh auth account {user} on {}", repo.host),
            Self::GithubToken => format!("the token for {repo}"),
            Self::AzLogin { user } => format!("az login account {user}"),
            Self::AzureToken => format!("the Azure DevOps token for {repo}"),
        }
    }

    /// The Azure CLI's environment for a call with this account and its `token`: a personal
    /// access token in [`AZURE_PAT_VAR`]; nothing for az's own sign-in, which az uses itself.
    pub(crate) fn az_env(&self, token: &str) -> Vec<(&'static str, String)> {
        match self {
            Self::AzureToken => vec![(AZURE_PAT_VAR, token.to_owned())],
            _ => Vec::new(),
        }
    }

    fn validate(&self, repo: &RepoRef) -> Result<()> {
        match (self.host(), repo.host_kind()) {
            (RepoHost::Github, RepoHost::AzureRepos) => bail!(
                "{repo} is on Azure DevOps: connect it with az login or an Azure DevOps token"
            ),
            (RepoHost::AzureRepos, RepoHost::Github) => {
                bail!("{repo} is on GitHub: connect it with gh auth or a GitHub token")
            }
            _ => {}
        }
        match self {
            Self::GhAuth { user } => {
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
            Self::AzLogin { user } => {
                if !azure_user_ok(user) {
                    bail!("{user:?} isn't an Azure CLI account's user name");
                }
            }
            Self::GithubToken | Self::AzureToken => {}
        }
        Ok(())
    }
}

/// Whether `user` can be an Azure DevOps user name, as az's sign-in and Azure DevOps' comment
/// threads give it (`ada@example.com`): nothing az would read as an option or a file.
pub(crate) fn azure_user_ok(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 256
        && !user.starts_with(['-', '@'])
        && !user.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Where the token of a [`RepoAccount::GithubToken`] or [`RepoAccount::AzureToken`] for
/// `repo` is kept.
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

/// A GitHub account its owner marks as a work account (`proofkin github work`, #2311): each
/// repository reached with it is a work repository (see [`crate::work_guard`]). Kept in the
/// profile (see [`crate::profile::ProfileConfig::work_accounts`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkAccount {
    /// The GitHub host it is on.
    pub host: String,
    /// Its login there.
    pub login: String,
}

impl WorkAccount {
    /// `login` on `host`, both trimmed and the host in lower case, once each is valid: a GitHub
    /// login, and a GitHub host's name. Azure Repos' repositories are work repositories
    /// whatever their account, so it has none to mark.
    pub fn new(host: &str, login: &str) -> Result<Self> {
        let (host, login) = (host.trim().to_ascii_lowercase(), login.trim().to_owned());
        let host_ok = !host.is_empty()
            && host.len() <= 253
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
        if !host_ok {
            bail!("{host:?} isn't a GitHub host");
        }
        if RepoHost::of_host(&host) == RepoHost::AzureRepos {
            bail!(
                "{host} is Azure Repos, whose repositories are work repositories whatever their \
                 account: there is no account to mark"
            );
        }
        let login_ok = !login.is_empty()
            && login.len() <= 100
            && !login.starts_with('-')
            && login
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        if !login_ok {
            bail!("{login:?} isn't a GitHub login");
        }
        Ok(Self { host, login })
    }

    /// Whether it is `login` on `host`.
    pub fn is(&self, host: &str, login: &str) -> bool {
        self.host.eq_ignore_ascii_case(host) && self.login.eq_ignore_ascii_case(login)
    }
}

impl fmt::Display for WorkAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.login, self.host)
    }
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

/// The command line tool an account signs in with: the GitHub CLI (`PROOFKIN_GH` overrides
/// it, see [`crate::github::gh_program`]), or the Azure CLI (`PROOFKIN_AZ` overrides it, see
/// [`az_program`]). Tests run a script in its place.
#[derive(Clone)]
pub struct Cli {
    program: PathBuf,
    /// Arguments before the tool's own (tests run a script through its interpreter).
    prefix: Vec<String>,
    host: RepoHost,
}

/// The Azure CLI (`PROOFKIN_AZ` overrides it, e.g. for tests). On Windows it is a batch file,
/// which isn't found without its extension.
pub fn az_program() -> PathBuf {
    crate::profile::env_setting_os("AZ")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "az.cmd" } else { "az" }))
}

impl Cli {
    pub fn gh() -> Self {
        Self::with_program(crate::github::gh_program(), Vec::new())
    }

    pub fn az() -> Self {
        Self::az_with_program(az_program(), Vec::new())
    }

    /// The CLI that reaches repositories on `host`.
    pub fn for_host(host: RepoHost) -> Self {
        match host {
            RepoHost::Github => Self::gh(),
            RepoHost::AzureRepos => Self::az(),
        }
    }

    pub fn with_program(program: impl Into<PathBuf>, prefix: Vec<String>) -> Self {
        Self {
            program: program.into(),
            prefix,
            host: RepoHost::Github,
        }
    }

    pub fn az_with_program(program: impl Into<PathBuf>, prefix: Vec<String>) -> Self {
        Self {
            program: program.into(),
            prefix,
            host: RepoHost::AzureRepos,
        }
    }

    /// The same GitHub CLI, to read its sign-ins with (see [`crate::gh_auth`]).
    pub(crate) fn gh_cli(&self) -> crate::gh_auth::GhCli {
        crate::gh_auth::GhCli::with_program(&self.program, self.prefix.clone())
    }

    fn name(&self) -> &'static str {
        match self.host {
            RepoHost::Github => "the GitHub CLI",
            RepoHost::AzureRepos => "the Azure CLI",
        }
    }

    /// The tool with `args`, without the credentials this process inherited.
    pub(crate) fn command(&self, args: &[&str]) -> tokio::process::Command {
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
        if self.host == RepoHost::AzureRepos {
            cmd.env_remove(AZURE_PAT_VAR)
                .env("AZURE_CORE_ONLY_SHOW_ERRORS", "true")
                .env("AZURE_CORE_NO_COLOR", "true");
        }
        cmd
    }

    pub(crate) async fn run(&self, cmd: &mut tokio::process::Command) -> Result<Output> {
        cmd.output()
            .await
            .with_context(|| format!("running {} ({})", self.name(), self.program.display()))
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
    token: AccountToken,
}

impl Checked {
    /// Where its token comes from: a gh auth account's is asked of gh again at each use.
    pub fn token(&self) -> &AccountToken {
        &self.token
    }
}

impl fmt::Debug for Checked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Checked")
            .field("account", &self.account)
            .field("reach", &self.reach)
            .field("token", &self.token)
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
    account.validate(repo)?;
    let token = match (&account, token) {
        (RepoAccount::GhAuth { .. }, None) => AccountToken::Gh(cli.gh_cli()),
        (RepoAccount::AzLogin { user }, None) => az_login_token(cli, user).await?.into(),
        (RepoAccount::GhAuth { .. }, Some(_)) => {
            bail!("a gh auth account takes no token: gh keeps it")
        }
        (RepoAccount::AzLogin { .. }, Some(_)) => {
            bail!("an az login account takes no token: az keeps its sign-in")
        }
        (RepoAccount::GithubToken | RepoAccount::AzureToken, Some(token)) => {
            clean_token(token)?.into()
        }
        (RepoAccount::GithubToken | RepoAccount::AzureToken, None) => {
            bail!("give the token for {repo}")
        }
    };
    let reach = reach(cli, repo, &account, &token).await?;
    let key = token_key(repo);
    if account.keeps_token()
        && let AccountToken::Given(token) = &token
    {
        store
            .set(&key, token)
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
    let token = token_source(repo, &account, store, cli).await?;
    checked(repo, account, token, cli).await
}

/// `account` with its `token`, once it has reached `repo` with it.
async fn checked(
    repo: &RepoRef,
    account: RepoAccount,
    token: AccountToken,
    cli: &Cli,
) -> Result<Checked> {
    let reach = reach(cli, repo, &account, &token).await?;
    Ok(Checked {
        account,
        reach,
        token,
    })
}

/// `repo`'s kept account and its token, without reaching the repository again: for the
/// pushes and pull requests of a repository [`connect`] checked, each time they need it.
pub async fn kept_account(
    profile_dir: &Path,
    repo: &RepoRef,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<(RepoAccount, String)> {
    let account = RepoAccounts::load(profile_dir)?
        .get(repo)
        .with_context(|| format!("{repo} has no account; connect it first"))?
        .clone();
    let token = token(repo, &account, store, cli).await?;
    Ok((account, token))
}

/// The GitHub account the repository `slug` on `host` was connected to, as the
/// `repo-accounts.json` of `profile` (a digital worker's owner's) keeps it: `None` when it was
/// connected to none, and the profile's GitHub account reaches it.
pub fn kept_github(profile: &Profile, host: &str, slug: &str) -> Result<Option<Connected>> {
    Ok(kept_github_accounts(profile)?.into_iter().find(|kept| {
        kept.repo.host.eq_ignore_ascii_case(host) && kept.repo.slug.eq_ignore_ascii_case(slug)
    }))
}

/// Every repository connected to a GitHub account, with that account, as the
/// `repo-accounts.json` of `profile` (a digital worker's owner's) keeps them.
pub fn kept_github_accounts(profile: &Profile) -> Result<Vec<Connected>> {
    let owner = profile.account_profile()?;
    let mut kept = RepoAccounts::load(&owner.dir)?.accounts;
    kept.retain(|kept| kept.account.host() == RepoHost::Github);
    Ok(kept)
}

/// The token of an account a repository on `host` was connected to, for calls to `host` that
/// are about no repository, and whether it is gh's: of an account gh (`cli`) signed in if there
/// is one, else a repository's own token. `None`: no repository there has an account whose token
/// can be read.
pub(crate) async fn github_token_on(
    profile: &Profile,
    host: &str,
    cli: &Cli,
) -> Option<(String, bool)> {
    let owner = profile.account_profile().ok()?;
    let mut kept = kept_github_accounts(&owner).ok()?;
    kept.retain(|kept| kept.repo.host.eq_ignore_ascii_case(host));
    kept.sort_by_key(|kept| kept.account.keeps_token());
    let store = OsCredentialStore::new(owner);
    for Connected { repo, account } in &kept {
        if let Ok(token) = token(repo, account, &store, cli).await {
            return Some((token, !account.keeps_token()));
        }
    }
    None
}

/// The GitHub account the linked repository `slug` on `host` is reached with, as git and the
/// GitHub CLI take it (#2191): the one it was connected to ([`kept_github`]), on its own host,
/// its token from gh (`cli`), asked at each use, or the OS credential store; else the profile's
/// GitHub account
/// ([`Profile::github`]). A pull request step's pushes, pull request and rounds, its clone's
/// updates and the boss's merges take it, as a repository on Azure Repos takes the account it
/// was connected to.
pub async fn github_for(
    profile: &Profile,
    host: &str,
    slug: &str,
    cli: &Cli,
) -> Result<GithubCredentials> {
    let owner = profile.account_profile()?;
    let Some(kept) = kept_github(&owner, host, slug)? else {
        return profile_github(&owner, cli).await;
    };
    kept_credentials(kept, &OsCredentialStore::new(owner), cli).await
}

/// `kept`'s account as git and the GitHub CLI take it, for each use to read its token.
pub(crate) async fn kept_credentials(
    kept: Connected,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<GithubCredentials> {
    let token = token_source(&kept.repo, &kept.account, store, cli).await?;
    Ok(GithubCredentials {
        user: kept.account.login(),
        host: kept.repo.host,
        token,
    })
}

/// The profile's own GitHub account ([`Profile::github`], a digital worker's owner's), its
/// token from gh (`cli`) at each use.
pub(crate) async fn profile_github(profile: &Profile, cli: &Cli) -> Result<GithubCredentials> {
    let owner = profile.account_profile()?;
    match &owner.config.github {
        Some(GithubAuth::Gh { user, host }) => Ok(GithubCredentials {
            user: user.clone(),
            host: host.clone(),
            token: AccountToken::Gh(cli.gh_cli()),
        }),
        None => owner.github(),
    }
}

/// Who [`github_for`] reaches the repository `slug` on `host` with, without its token: the
/// host and login (`x-access-token` for a token, as git names its user). `None`: it was
/// connected to none, and the profile isn't signed in to GitHub.
pub fn github_account_for(
    profile: &Profile,
    host: &str,
    slug: &str,
) -> Result<Option<(String, String)>> {
    Ok(match kept_github(profile, host, slug)? {
        Some(kept) => Some((kept.repo.host, kept.account.login())),
        None => profile.github_account(),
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

/// Where the token `account` uses for `repo` comes from: a gh auth account's is asked of gh
/// (`cli`) at each use, and another's is read now.
pub(crate) async fn token_source(
    repo: &RepoRef,
    account: &RepoAccount,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<AccountToken> {
    Ok(match account {
        RepoAccount::GhAuth { .. } => AccountToken::Gh(cli.gh_cli()),
        _ => AccountToken::Given(token(repo, account, store, cli).await?),
    })
}

/// The token `account` uses for `repo` now, for one use: ask again for the next.
pub async fn token(
    repo: &RepoRef,
    account: &RepoAccount,
    store: &dyn CredentialStore,
    cli: &Cli,
) -> Result<String> {
    match account {
        RepoAccount::GhAuth { user } => gh_auth_token(cli, &repo.host, user).await,
        RepoAccount::AzLogin { user } => az_login_token(cli, user).await,
        RepoAccount::GithubToken | RepoAccount::AzureToken => {
            store.get(&token_key(repo))?.ok_or_else(|| {
                anyhow!(
                    "no token for {repo} is in the OS credential store; connect it again with a new token"
                )
            })
        }
    }
}

/// The user the Azure CLI signed in on this machine (`az account show`), if it has: the
/// account Connect a repository offers for a repository on Azure Repos.
pub async fn az_signed_in(cli: &Cli) -> Option<String> {
    az_account(cli).await.ok()?.map(|(user, _)| user)
}

/// The user the Azure CLI signed in on this machine and its tenant (`az account show`):
/// `None` when it isn't signed in; an error when az doesn't run.
pub async fn az_account(cli: &Cli) -> Result<Option<(String, Option<String>)>> {
    let mut cmd = cli.command(&["account", "show", "--output", "json"]);
    let out = tokio::time::timeout(std::time::Duration::from_secs(60), cli.run(&mut cmd))
        .await
        .map_err(|_| anyhow!("the Azure CLI didn't answer in 60 s"))??;
    if !out.status.success() {
        return Ok(None);
    }
    let Ok(shown) = serde_json::from_slice::<Value>(&out.stdout) else {
        return Ok(None);
    };
    let Some(user) = shown["user"]["name"].as_str().map(str::trim) else {
        return Ok(None);
    };
    if !azure_user_ok(user) {
        return Ok(None);
    }
    let tenant = shown["tenantId"]
        .as_str()
        .map(str::trim)
        .filter(|t| tenant_ok(t))
        .map(str::to_owned);
    Ok(Some((user.to_owned(), tenant)))
}

/// Whether `tenant` can be a Microsoft Entra tenant, as `az account show` gives it (an id, or
/// a domain such as `contoso.onmicrosoft.com`): safe to show in a command to run.
pub(crate) fn tenant_ok(tenant: &str) -> bool {
    !tenant.is_empty()
        && tenant.len() <= 100
        && !tenant.starts_with(['-', '.'])
        && tenant
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
}

/// Checks that `account`, an account gh or az signed in on this machine, reaches `repo` now,
/// keeping nothing (see [`keep_login`]). A token account is refused: its token is kept where
/// it was given.
pub async fn check_login(repo: &RepoRef, account: RepoAccount, cli: &Cli) -> Result<Checked> {
    account.validate(repo)?;
    let token = match &account {
        RepoAccount::GhAuth { .. } => AccountToken::Gh(cli.gh_cli()),
        RepoAccount::AzLogin { user } => AccountToken::Given(az_login_token(cli, user).await?),
        RepoAccount::GithubToken | RepoAccount::AzureToken => {
            bail!("a token account isn't signed in on a machine: it keeps its token")
        }
    };
    checked(repo, account, token, cli).await
}

/// Keeps `account`, a gh auth or az login account [`check_login`] checked, as `repo`'s account
/// in the profile's `repo-accounts.json`, deleting a token it used before from `store`.
pub fn keep_login(
    profile_dir: &Path,
    repo: &RepoRef,
    account: RepoAccount,
    store: &dyn CredentialStore,
) -> Result<()> {
    if account.keeps_token() {
        bail!("a token account is connected with its token");
    }
    let before = RepoAccounts::update(profile_dir, |accounts| accounts.set(repo, account))?;
    if before.as_ref().is_some_and(RepoAccount::keeps_token) {
        store
            .delete(&token_key(repo))
            .with_context(|| format!("deleting the token {repo} used before"))?;
    }
    Ok(())
}

/// An Azure DevOps token for `user`, whom the Azure CLI must have signed in (`az login`).
async fn az_login_token(cli: &Cli, user: &str) -> Result<String> {
    let out = cli
        .run(&mut cli.command(&["account", "show", "--output", "json"]))
        .await?;
    if !out.status.success() {
        bail!(
            "the Azure CLI isn't signed in ({}); sign {user} in with: az login",
            shorten(String::from_utf8_lossy(&out.stderr).trim())
        );
    }
    let shown: Value =
        serde_json::from_slice(&out.stdout).context("reading the Azure CLI's account")?;
    let signed_in = shown["user"]["name"].as_str().unwrap_or_default();
    if !signed_in.eq_ignore_ascii_case(user) {
        let signed_in: String = signed_in.chars().filter(|c| !c.is_control()).collect();
        bail!(
            "the Azure CLI is signed in as {}, not {user}; sign {user} in with: az login",
            shorten(&signed_in)
        );
    }
    let out = cli
        .run(&mut cli.command(&[
            "account",
            "get-access-token",
            "--resource",
            AZURE_DEVOPS_RESOURCE,
            "--output",
            "json",
        ]))
        .await?;
    let token = serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .and_then(|v| v["accessToken"].as_str().map(str::to_owned))
        .unwrap_or_default();
    if !out.status.success() || token.is_empty() {
        bail!(
            "the Azure CLI has no Azure DevOps token for {user} ({}); sign in again with: az login",
            shorten(String::from_utf8_lossy(&out.stderr).trim())
        );
    }
    Ok(token)
}

async fn gh_auth_token(cli: &Cli, host: &str, user: &str) -> Result<String> {
    Ok(cli.gh_cli().token(host, user).await?.into_string())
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

/// Asks `repo`'s host for `repo` with `account` and its `token`.
async fn reach(
    cli: &Cli,
    repo: &RepoRef,
    account: &RepoAccount,
    token: &AccountToken,
) -> Result<Reach> {
    let (label, login) = (account.describe(repo), account.login());
    match repo.host_kind() {
        RepoHost::Github => reach_github(cli, repo, &label, &login, token).await,
        RepoHost::AzureRepos => {
            let token = token.read(&repo.host, &login).await?;
            reach_azure(cli, repo, account, &label, &token).await
        }
    }
}

/// Asks Azure Repos for `repo` (`az repos show`), with az's own sign-in or the token in az's
/// environment. Azure DevOps doesn't say there whether the account may push: a push it
/// refuses says so, so an account that sees the repository counts as one that writes.
async fn reach_azure(
    cli: &Cli,
    repo: &RepoRef,
    account: &RepoAccount,
    label: &str,
    token: &str,
) -> Result<Reach> {
    let azure = AzureRepo::of_linked(&repo.host, &repo.slug)?;
    let organization = format!("--organization={}", azure.organization_url());
    let project = format!("--project={}", azure.project);
    let repository = format!("--repository={}", azure.repository);
    let mut cmd = cli.command(&[
        "repos",
        "show",
        &organization,
        &project,
        &repository,
        "--output",
        "json",
    ]);
    cmd.envs(account.az_env(token));
    let out = cli.run(&mut cmd).await?;
    if !out.status.success() {
        return Err(azure_unreachable(repo, label, &out));
    }
    let json: Value = serde_json::from_slice(&out.stdout)
        .with_context(|| format!("reading Azure DevOps' answer about {repo}"))?;
    Ok(Reach {
        permission: RepoPermission::Write,
        private: !json["project"]["visibility"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case("public")),
    })
}

/// What is wrong when `account` can't reach `repo`, from az's failed `az repos show`.
fn azure_unreachable(repo: &RepoRef, account: &str, out: &Output) -> anyhow::Error {
    let said = shorten(String::from_utf8_lossy(&out.stderr).trim());
    let lower = said.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    if has(&["'repos' is misspelled", "az extension add"]) {
        anyhow!(
            "the Azure CLI can't reach Azure Repos ({said}); add its extension with: az extension \
             add --name azure-devops"
        )
    } else if has(&["tf401019", "vs800075", "does not exist", "not found"]) {
        anyhow!(
            "{account} can't see {repo}: the repository doesn't exist, or the account has no \
             access to it ({said})"
        )
    } else if has(&[
        "tf400813",
        "401",
        "unauthorized",
        "az login",
        "authenticat",
        "expired",
    ]) {
        anyhow!(
            "Azure DevOps refused {account} for {repo}: its token is wrong, expired or revoked, \
             or az's sign-in ended ({said})"
        )
    } else {
        anyhow!("couldn't reach {repo} with {account}: {said}")
    }
}

/// Asks GitHub for `repo` with the `token` of `login`.
async fn reach_github(
    cli: &Cli,
    repo: &RepoRef,
    account: &str,
    login: &str,
    token: &AccountToken,
) -> Result<Reach> {
    let endpoint = format!("repos/{}", repo.slug);
    let ask = |token: String| {
        let mut cmd = cli.command(&["api", "--hostname", &repo.host, &endpoint]);
        cmd.envs([
            ("GH_TOKEN", token.as_str()),
            ("GH_ENTERPRISE_TOKEN", token.as_str()),
            ("GH_HOST", repo.host.as_str()),
        ]);
        async move { cli.run(&mut cmd).await }
    };
    let refused = crate::github::token_refused;
    let out = token.call(&repo.host, login, refused, ask).await?;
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
pub(crate) fn http_status(stderr: &str) -> Option<u16> {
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
        assert_eq!(checked.token(), &AccountToken::from("ghp_fixture_token"));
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
    async fn an_azure_devops_token_stays_out_of_the_profile_files_and_off_azs_command_line() {
        const PAT: &str = "azure_pat_fixture";
        let tmp = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(&tmp.path().join("profiles"), "agent").unwrap();
        profile.save().unwrap();
        // The Azure Repos tests' fake az, which records each call and the token in its
        // environment.
        let dir = tmp.path().join("az");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-az.cjs");
        std::fs::write(
            &script,
            include_str!("../tests/fixtures/azure_repos_az.cjs"),
        )
        .unwrap();
        std::fs::write(dir.join("state.json"), r#"{"prs":[]}"#).unwrap();
        let az = Cli::az_with_program("node", vec![script.display().to_string()]);
        let repo = RepoRef::from_remote("https://dev.azure.com/acme/app/_git/app").unwrap();
        let store = FakeStore::default();

        connect(
            &profile.dir,
            &repo,
            RepoAccount::AzureToken,
            Some(PAT),
            &store,
            &az,
        )
        .await
        .unwrap();
        assert_eq!(
            store.get("repo-token/dev.azure.com/acme/app/app").unwrap(),
            Some(PAT.to_owned())
        );
        let checked = account_for(&profile.dir, &repo, &store, &az).await.unwrap();
        assert_eq!(checked.account, RepoAccount::AzureToken);
        assert_eq!(checked.token(), &AccountToken::from(PAT));

        let saved = all_text(&profile.dir);
        assert!(saved.contains("acme/app/app"), "{saved}");
        assert!(saved.contains("azure-token"), "{saved}");
        assert!(!saved.contains(PAT), "{saved}");
        // az got the token in its environment, never on its command line.
        let calls: Vec<Value> = std::fs::read_to_string(dir.join("calls.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        for call in &calls {
            assert!(
                call["args"][0] == "repos" && call["args"][1] == "show",
                "{call}"
            );
            assert!(!call["args"].to_string().contains(PAT), "{call}");
            assert_eq!(call["pat"], PAT, "{call}");
        }

        assert!(disconnect(&profile.dir, &repo, &store).unwrap());
        assert!(store.keys().is_empty());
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
        let token = checked.token().read("github.com", "octo").await.unwrap();
        assert_eq!(token, "gh-octo-token");

        let nobody = RepoAccount::GhAuth {
            user: "nobody".into(),
        };
        let err = connect(tmp.path(), &app(), nobody, None, &store, &gh)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no GitHub CLI token for nobody on github.com"),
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
    fn azure_repos_remotes_are_recognized_and_pick_the_host_and_its_accounts() {
        for url in [
            "https://dev.azure.com/acme/My%20Project/_git/app",
            "https://acme@dev.azure.com/acme/My%20Project/_git/app",
            "https://acme.visualstudio.com/My%20Project/_git/app",
            "https://acme.visualstudio.com/DefaultCollection/My%20Project/_git/app",
            "git@ssh.dev.azure.com:v3/acme/My%20Project/app",
            "acme@vs-ssh.visualstudio.com:v3/acme/My%20Project/app",
            "https://dev.azure.com/acme/My%20Project/_git/app/pullrequest/7",
        ] {
            assert_eq!(RepoHost::of_remote(url), RepoHost::AzureRepos, "{url}");
            let repo = RepoRef::from_remote(url).unwrap();
            assert_eq!(
                (repo.host.as_str(), repo.slug.as_str()),
                ("dev.azure.com", "acme/My Project/app"),
                "{url}"
            );
        }
        let azure = AzureRepo::parse_remote("https://dev.azure.com/acme/_git/app").unwrap();
        assert_eq!(azure.slug(), "acme/app/app");
        let azure = AzureRepo::of_linked("dev.azure.com", "acme/My Project/app").unwrap();
        assert_eq!(
            azure.pull_request_url(7),
            "https://dev.azure.com/acme/My%20Project/_git/app/pullrequest/7"
        );
        for url in [
            "https://github.com/octo/app",
            "git@github.com:octo/app.git",
            "octo/app",
        ] {
            assert_eq!(RepoHost::of_remote(url), RepoHost::Github, "{url}");
        }
        assert_eq!(
            RepoRef::from_remote("https://github.com/octo/app").unwrap(),
            app()
        );
        // Not a repository, or a name az would read as an option or a file to read.
        for bad in [
            "https://dev.azure.com/acme",
            "https://dev.azure.com/acme/proj/_git/-x",
            "https://dev.azure.com/acme/proj/_git/%40file",
        ] {
            assert!(AzureRepo::parse_remote(bad).is_err(), "{bad}");
        }
        // Each host's repositories connect only to its own accounts.
        let on_azure = azure.repo_ref();
        let octo = RepoAccount::GhAuth {
            user: "octo".into(),
        };
        let az = RepoAccount::AzLogin {
            user: "octo@example.com".into(),
        };
        assert!(octo.validate(&on_azure).is_err());
        assert!(RepoAccount::GithubToken.validate(&on_azure).is_err());
        assert!(az.validate(&on_azure).is_ok());
        assert!(RepoAccount::AzureToken.validate(&on_azure).is_ok());
        assert!(az.validate(&app()).is_err());
        assert!(RepoAccount::AzureToken.validate(&app()).is_err());
    }

    /// ADO-1 (#2384): a pull request's ID is unique in its organization only, so `az repos pr
    /// show` can answer with another project's pull request: one in a same-named repository
    /// of another project, or in another organization, isn't this repository's, nor is one
    /// whose project Azure DevOps didn't name; one of its own organization, project and
    /// repository, named in any case, is.
    #[test]
    fn a_pull_request_in_another_project_with_a_same_named_repository_doesnt_match() {
        let azure = AzureRepo::of_linked(AZURE_HOST, "acme/app/app").unwrap();
        let pr = |organization: &str, project: &str, repository: &str| {
            serde_json::json!({
                "pullRequestId": 7,
                "url": format!(
                    "https://dev.azure.com/{organization}/0b7b/_apis/git/repositories/9f2c\
                     /pullRequests/7"
                ),
                "repository": { "name": repository, "project": { "name": project } },
            })
        };
        assert_eq!(azure.holds_pull_request(&pr("acme", "app", "app")), Ok(()));
        assert_eq!(azure.holds_pull_request(&pr("Acme", "APP", "App")), Ok(()));
        let mut old_url = pr("acme", "app", "app");
        old_url["url"] = "https://acme.visualstudio.com/0b7b/_apis/git/pullRequests/7".into();
        assert_eq!(azure.holds_pull_request(&old_url), Ok(()));

        let another = |pr: Value| azure.holds_pull_request(&pr).unwrap_err();
        assert_eq!(
            another(pr("acme", "web", "app")),
            "it is in another project"
        );
        assert_eq!(
            another(pr("acme", "app", "api")),
            "it is in another repository"
        );
        assert_eq!(
            another(pr("contoso", "app", "app")),
            "it is in another organization"
        );
        let mut unnamed = pr("acme", "app", "app");
        unnamed["repository"]["project"] = Value::Null;
        assert_eq!(another(unnamed), "it is in another project");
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
