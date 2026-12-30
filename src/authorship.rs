//! Who a task's commits are by (#1208). They are authored as the folder's owner on GitHub, with
//! the account the folder's repository was connected to, else the owner's own (#2191): with
//! their git's email if GitHub verified it for that account, else the account's public
//! email, else its `ID+login@users.noreply.<host>` address; never a made-up one. Trailers say
//! which AI agent and model made the change, and the commits are signed when the owner's git
//! is set to sign (`commit.gpgsign`, or `gpg.format=ssh` with `user.signingkey`).

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;

use crate::github::{Repo, RepoStore};
use crate::llm::Provider;
use crate::profile::{INHERITED_CREDENTIAL_VARS, Profile};
use crate::repo_account::{Cli, Connected, RepoAccount};

/// The git settings that decide who a commit is by and whether it is signed.
const SETTINGS: &str = r"^(user\.name|user\.email|user\.signingkey|commit\.gpgsign|gpg\.format)$";

/// Who commits when the owner has neither a GitHub account nor a git identity: a local
/// folder's tasks, whose commits GitHub never sees.
pub const FALLBACK_NAME: &str = "Proofkin";
pub const FALLBACK_EMAIL: &str = "noreply@proofkin.invalid";

/// The address task commits were made with before #1208, which GitHub's commit rules refuse.
const LOCALHOST: &str = "proofkin@localhost";

/// The trailer that names the model that made a change.
pub const MODEL_TRAILER: &str = "AI-Model";

/// How long an account GitHub described is used before it is read again; one GitHub didn't
/// describe is read again sooner.
const KEEP: Duration = Duration::from_secs(60 * 60);
const RETRY: Duration = Duration::from_secs(5 * 60);
/// How long reading the account from GitHub may take before the commits go without it.
const LOOKUP_WAIT: Duration = Duration::from_secs(20);

/// The owner's git settings that decide a commit's author and its signing, as git reads them
/// in a checkout (its repository's, the user's and the system's; the last one set wins).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitSettings {
    pub name: Option<String>,
    pub email: Option<String>,
    /// `commit.gpgsign`, when set.
    pub gpgsign: Option<bool>,
    /// `gpg.format` in lower case: `openpgp`, `x509` or `ssh`.
    pub format: Option<String>,
    pub signing_key: Option<String>,
}

impl GitSettings {
    /// From what `git config --get-regexp` printed: on each line a key and its value, or the
    /// key alone for a boolean set without a value (true).
    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let (key, value) = match line.split_once(' ') {
                Some((key, value)) => (key, Some(value)),
                None => (line, None),
            };
            let text = value
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            match key {
                "user.name" => settings.name = text,
                "user.email" => settings.email = text,
                "user.signingkey" => settings.signing_key = text,
                "commit.gpgsign" => settings.gpgsign = Some(truthy(value)),
                "gpg.format" => settings.format = text.map(|f| f.to_ascii_lowercase()),
                _ => {}
            }
        }
        settings
    }

    /// Whether the owner's git signs commits: as `commit.gpgsign` says, else when SSH signing
    /// is set up (`gpg.format=ssh` with `user.signingkey`).
    pub fn signs(&self) -> bool {
        self.gpgsign
            .unwrap_or_else(|| self.ssh() && self.signing_key.is_some())
    }

    fn ssh(&self) -> bool {
        self.format.as_deref() == Some("ssh")
    }

    /// How commits are signed, None when they aren't. Without `user.signingkey`, GnuPG picks
    /// the key of the owner's git email, as it would for the owner's own commits (the commits'
    /// email may be another one of theirs).
    fn signing(&self) -> Option<Signing> {
        if !self.signs() {
            return None;
        }
        Some(match (&self.signing_key, &self.email) {
            (None, Some(email)) if !self.ssh() && email_ok(email) => Signing::Key(email.clone()),
            _ => Signing::Default,
        })
    }

    /// Who commits are by: the owner's GitHub account (see [`GithubUser::author`]) when it
    /// is known, else their git identity, else [`FALLBACK_NAME`] and [`FALLBACK_EMAIL`].
    pub fn identity(&self, github: Option<&GithubUser>) -> CommitIdentity {
        let (name, email) = match github {
            Some(user) => user.author(self.name.as_deref(), self.email.as_deref()),
            None => {
                let name = self.name.as_deref().map(clean_name).unwrap_or_default();
                match &self.email {
                    Some(email) if email_ok(email) && !name.is_empty() => (name, email.clone()),
                    _ => (FALLBACK_NAME.to_owned(), FALLBACK_EMAIL.to_owned()),
                }
            }
        };
        CommitIdentity {
            name,
            email,
            signing: self.signing(),
        }
    }
}

fn truthy(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return true;
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => true,
        "false" | "no" | "off" | "" => false,
        number => number.parse::<i64>().is_ok_and(|n| n != 0),
    }
}

fn settings_command(dir: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(["config", "--get-regexp", SETTINGS])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    cmd
}

/// The owner's git settings in the checkout at `dir`; none when git can't read them.
pub async fn git_settings(dir: &Path) -> GitSettings {
    let mut cmd = tokio::process::Command::from(settings_command(dir));
    cmd.kill_on_drop(true);
    match cmd.output().await {
        Ok(out) => GitSettings::parse(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => GitSettings::default(),
    }
}

/// [`git_settings`], where nothing can be awaited.
pub fn git_settings_blocking(dir: &Path) -> GitSettings {
    match settings_command(dir).output() {
        Ok(out) => GitSettings::parse(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => GitSettings::default(),
    }
}

/// How a commit is signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signing {
    /// With the key git picks: `user.signingkey`, else the committer's.
    Default,
    /// With GnuPG's key for this user ID.
    Key(String),
}

/// Who a commit is authored and committed by, and how it is signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitIdentity {
    pub name: String,
    pub email: String,
    /// None: it isn't signed.
    pub signing: Option<Signing>,
}

impl CommitIdentity {
    /// The settings that make it a git command's author and committer, before the command.
    pub fn config_args(&self) -> [String; 4] {
        [
            "-c".to_owned(),
            format!("user.name={}", self.name),
            "-c".to_owned(),
            format!("user.email={}", self.email),
        ]
    }

    /// The option of `git commit` and `git commit-tree` that signs, or doesn't sign, the
    /// commit, whatever else the owner's git says.
    pub fn sign_arg(&self) -> String {
        match &self.signing {
            None => "--no-gpg-sign".to_owned(),
            Some(Signing::Default) => "--gpg-sign".to_owned(),
            Some(Signing::Key(key)) => format!("--gpg-sign={key}"),
        }
    }
}

/// The owner's GitHub account, as GitHub describes it to its own token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GithubUser {
    pub host: String,
    pub login: String,
    /// Its number, for its `ID+login@users.noreply.<host>` address.
    pub id: Option<u64>,
    /// The name on its profile.
    pub name: Option<String>,
    /// The email on its profile.
    pub public_email: Option<String>,
    /// The emails GitHub verified for it (readable with the token's `user:email` scope).
    pub verified: Vec<String>,
}

impl GithubUser {
    /// Account `login` on `host`, with what GitHub answered for `user` and `user/emails`,
    /// when it is that account's answer.
    pub fn from_api(host: &str, login: &str, user: Option<&Value>, emails: Option<&Value>) -> Self {
        let text = |value: &Value| {
            value
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let user = user.filter(|user| {
            user["login"]
                .as_str()
                .is_some_and(|l| l.eq_ignore_ascii_case(login))
        });
        let emails = emails.filter(|_| user.is_some());
        Self {
            host: host.to_owned(),
            login: login.to_owned(),
            id: user.and_then(|user| user["id"].as_u64()),
            name: user.and_then(|user| text(&user["name"])),
            public_email: user.and_then(|user| text(&user["email"])),
            verified: emails
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|email| email["verified"] == true)
                .filter_map(|email| text(&email["email"]))
                .collect(),
        }
    }

    /// The account's address GitHub links commits to without showing an email.
    pub fn noreply(&self) -> String {
        match self.id {
            Some(id) => format!("{id}+{}@users.noreply.{}", self.login, self.host),
            None => format!("{}@users.noreply.{}", self.login, self.host),
        }
    }

    /// The name and email commits are authored with: the owner's git email (`git_email`)
    /// when GitHub verified it for the account, else its public email, else its noreply
    /// address, so GitHub links them to the account without showing an email the owner keeps
    /// private; the name on its profile, else the owner's git name, else its login.
    pub fn author(&self, git_name: Option<&str>, git_email: Option<&str>) -> (String, String) {
        let verified = git_email.filter(|email| {
            self.verified
                .iter()
                .any(|verified| verified.eq_ignore_ascii_case(email))
        });
        let email = [verified, self.public_email.as_deref()]
            .into_iter()
            .flatten()
            .find(|email| email_ok(email))
            .map_or_else(|| self.noreply(), str::to_owned);
        let name = [self.name.as_deref(), git_name]
            .into_iter()
            .flatten()
            .map(clean_name)
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| self.login.clone());
        (name, email)
    }
}

fn email_ok(email: &str) -> bool {
    email.len() <= 254
        && email.contains('@')
        && !email.eq_ignore_ascii_case(LOCALHOST)
        && !email
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>'))
}

fn clean_name(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>'))
        .collect();
    let name: String = name.trim().chars().take(100).collect();
    name.trim_end().to_owned()
}

/// Whether `host` is a host name a link or an email address can have.
pub(crate) fn host_ok(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

/// The folder owner's GitHub account, for their commits' author (a fake in tests).
#[async_trait]
pub trait OwnerAccount: Send + Sync {
    /// The account as far as it can be read now; None when the owner has none.
    async fn github(&self) -> Option<GithubUser>;

    /// The account for the commits of a task in folder `share`: the one its linked repository
    /// was connected to, when it was (#2191, see [`crate::repo_account::github_for`]), else
    /// [`OwnerAccount::github`]'s.
    async fn github_for(&self, share: &str) -> Option<GithubUser> {
        let _ = share;
        self.github().await
    }
}

/// [`OwnerAccount`] of a profile's GitHub accounts, each read from GitHub with its token and
/// kept for a while: the one a folder's linked repository was connected to, else the
/// profile's own.
pub struct ProfileAccount {
    profile: Profile,
    /// The GitHub CLI asked for an account's token; `None`: [`Cli::gh`].
    gh: Option<Cli>,
    /// What was read of each account, and when.
    read: Mutex<HashMap<Whose, (Instant, Option<GithubUser>)>>,
}

/// Whose GitHub account a folder's commits are by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Whose {
    /// Account `login` on `host`.
    Login { host: String, login: String },
    /// The token the repository `slug` on `host` was connected to: GitHub says whose it is.
    Token { host: String, slug: String },
}

impl ProfileAccount {
    pub fn new(profile: Profile) -> Self {
        Self {
            profile,
            gh: None,
            read: Mutex::default(),
        }
    }

    /// With `gh` asked for an account's token.
    #[cfg(test)]
    pub(crate) fn with_gh(profile: Profile, gh: Cli) -> Self {
        Self {
            gh: Some(gh),
            ..Self::new(profile)
        }
    }

    /// Whose account the commits in folder `share` (none: no folder) are by, with the
    /// repository the folder is linked to: the account that repository was connected to, else
    /// the profile's. None when there is none.
    fn whose(profile: &Profile, share: Option<&str>) -> Option<(Whose, Option<Repo>)> {
        let repo = share.and_then(|share| {
            RepoStore::load(&profile.repos_path())
                .ok()?
                .get(share)
                .ok()
                .cloned()
        });
        let kept = match &repo {
            Some(repo) => crate::repo_account::kept_github(profile, &repo.host, &repo.slug).ok()?,
            None => None,
        };
        let whose = match kept {
            Some(Connected {
                repo: kept,
                account: RepoAccount::GhAuth { user },
            }) => Whose::Login {
                host: kept.host,
                login: user,
            },
            Some(Connected { repo: kept, .. }) => Whose::Token {
                host: kept.host,
                slug: kept.slug,
            },
            None => {
                let (host, login) = profile.github_account()?;
                Whose::Login { host, login }
            }
        };
        Some((whose, repo))
    }

    /// What GitHub says of `whose` account, read with its token, `repo`'s (none: the
    /// profile's).
    async fn look_up(
        &self,
        profile: &Profile,
        whose: &Whose,
        repo: Option<&Repo>,
    ) -> Option<GithubUser> {
        let (host, login) = match whose {
            Whose::Login { host, login } => (host.as_str(), Some(login.as_str())),
            Whose::Token { host, .. } => (host.as_str(), None),
        };
        if !host_ok(host) || login.is_some_and(|login| !crate::github::login_ok(login)) {
            return None;
        }
        let gh = self.gh.clone().unwrap_or_else(Cli::gh);
        let creds = match repo {
            Some(repo) => {
                crate::repo_account::github_for(profile, &repo.host, &repo.slug, &gh).await
            }
            None => crate::repo_account::profile_github(profile, &gh).await,
        };
        let creds = match creds {
            Ok(creds) => creds.with_token().await,
            Err(error) => Err(error),
        };
        let Ok(creds) = creds else {
            // A token's account is GitHub's to say.
            return login.map(|login| GithubUser::from_api(host, login, None, None));
        };
        let api = crate::tracker::GhApi::new(creds);
        let read = async {
            let user = api.rest("GET", "user", None).await.ok();
            // Without the token's `user:email` scope, GitHub refuses: the noreply address
            // or the public email is used then.
            let emails = match &user {
                Some(_) => api.rest("GET", "user/emails", None).await.ok(),
                None => None,
            };
            (user, emails)
        };
        let (user, emails) = tokio::time::timeout(LOOKUP_WAIT, read)
            .await
            .unwrap_or_default();
        let login = match login {
            Some(login) => login.to_owned(),
            None => user
                .as_ref()
                .and_then(|user| user["login"].as_str())
                .filter(|login| crate::github::login_ok(login))?
                .to_owned(),
        };
        Some(GithubUser::from_api(
            host,
            &login,
            user.as_ref(),
            emails.as_ref(),
        ))
    }

    /// The account for the commits in folder `share` (none: the profile's), as last read
    /// while that is recent enough.
    async fn account(&self, share: Option<&str>) -> Option<GithubUser> {
        let profile = self.profile.clone();
        let share = share.map(str::to_owned);
        let (profile, (whose, repo)) = tokio::task::spawn_blocking(move || {
            let profile = profile.reload().unwrap_or(profile);
            let whose = Self::whose(&profile, share.as_deref())?;
            Some((profile, whose))
        })
        .await
        .ok()??;
        if let Some((at, user)) = self.read.lock().unwrap().get(&whose) {
            let keep = if user.as_ref().is_some_and(|user| user.id.is_some()) {
                KEEP
            } else {
                RETRY
            };
            if at.elapsed() < keep {
                return user.clone();
            }
        }
        let user = self.look_up(&profile, &whose, repo.as_ref()).await;
        self.read
            .lock()
            .unwrap()
            .insert(whose, (Instant::now(), user.clone()));
        user
    }
}

#[async_trait]
impl OwnerAccount for ProfileAccount {
    async fn github(&self) -> Option<GithubUser> {
        self.account(None).await
    }

    async fn github_for(&self, share: &str) -> Option<GithubUser> {
        self.account(Some(share)).await
    }
}

/// The name of `provider`'s AI agent, as commits and pull requests name it.
pub fn agent_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Copilot => "Copilot",
        Provider::Claude => "Claude",
        Provider::Codex => "Codex",
    }
}

/// The `Co-authored-by` trailer that says `provider`'s agent made a change, which GitHub
/// shows as its co-author.
pub fn co_author(provider: Provider) -> String {
    let address = match provider {
        Provider::Copilot => "223556219+Copilot@users.noreply.github.com",
        Provider::Claude => "noreply@anthropic.com",
        Provider::Codex => "noreply@openai.com",
    };
    format!("Co-authored-by: {} <{address}>", agent_name(provider))
}

/// The trailers that say an AI agent made a change: its co-author, and the model when it is
/// known.
pub fn ai_trailers(provider: Provider, model: Option<&str>) -> Vec<String> {
    let mut trailers = vec![co_author(provider)];
    if let Some(model) = model.map(clean_model).filter(|model| !model.is_empty()) {
        trailers.push(format!("{MODEL_TRAILER}: {model}"));
    }
    trailers
}

fn clean_model(model: &str) -> String {
    let words: Vec<&str> = model.split_whitespace().collect();
    words
        .join(" ")
        .chars()
        .filter(|c| !c.is_control() && *c != '`')
        .take(100)
        .collect()
}

/// `message` with `trailers` as its last paragraph.
pub fn with_trailers(message: &str, trailers: &[String]) -> String {
    if trailers.is_empty() {
        return message.to_owned();
    }
    format!("{}\n\n{}", message.trim_end(), trailers.join("\n"))
}

/// The model a commit message names in the trailers of its last paragraph.
pub fn model_of(message: &str) -> Option<String> {
    let trailers = message.trim_end().rsplit("\n\n").next()?;
    let prefix = format!("{MODEL_TRAILER}: ");
    trailers
        .lines()
        .find_map(|line| line.strip_prefix(&prefix))
        .map(clean_model)
        .filter(|model| !model.is_empty())
}

/// The model commit `commit` of the repository at `repo` names (see [`model_of`]).
pub async fn commit_model(repo: &Path, commit: &str) -> Option<String> {
    if commit.is_empty() || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(repo)
        .args(["show", "-s", "--format=%B", commit, "--"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for var in INHERITED_CREDENTIAL_VARS {
        cmd.env_remove(var);
    }
    let out = cmd.output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    model_of(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn octocat(emails: Value) -> GithubUser {
        let user = json!({"login": "Octocat", "id": 583231, "name": "The Octocat",
            "email": "octo@example.com"});
        GithubUser::from_api("github.com", "octocat", Some(&user), Some(&emails))
    }

    /// #1208: a task commit's author is the owner's git email when GitHub verified it for
    /// their account, else the account's public email, else its noreply address (with its
    /// number when GitHub said it); never `proofkin@localhost`, even when the owner's git
    /// says so.
    #[test]
    fn a_commit_is_authored_with_the_owners_verified_public_or_noreply_github_email() {
        let emails = json!([
            {"email": "Mona@Work.example", "verified": true, "primary": true},
            {"email": "unverified@example.com", "verified": false},
        ]);
        let user = octocat(emails);
        let git = |email: &str| GitSettings {
            name: Some("Mona Git".into()),
            email: Some(email.into()),
            ..GitSettings::default()
        };
        let verified = git("mona@work.example").identity(Some(&user));
        assert_eq!(
            (verified.name.as_str(), verified.email.as_str()),
            ("The Octocat", "mona@work.example")
        );
        assert_eq!(verified.signing, None);
        let unverified = git("unverified@example.com").identity(Some(&user));
        assert_eq!(unverified.email, "octo@example.com", "its public email");

        let private = GithubUser {
            public_email: None,
            name: None,
            ..user.clone()
        };
        let noreply = git(LOCALHOST).identity(Some(&private));
        assert_eq!(
            (noreply.name.as_str(), noreply.email.as_str()),
            ("Mona Git", "583231+octocat@users.noreply.github.com")
        );
        // GitHub didn't answer, or answered for another account: its login's noreply address.
        let other = json!({"login": "someone-else", "id": 7, "email": "else@example.com"});
        let unread = GithubUser::from_api("ghe.example", "octocat", Some(&other), None);
        assert_eq!(
            GitSettings::default().identity(Some(&unread)),
            CommitIdentity {
                name: "octocat".into(),
                email: "octocat@users.noreply.ghe.example".into(),
                signing: None,
            }
        );

        // Without a GitHub account: the owner's git identity, never proofkin@localhost.
        let own = git("mona@home.example").identity(None);
        assert_eq!(
            (own.name.as_str(), own.email.as_str()),
            ("Mona Git", "mona@home.example")
        );
        for settings in [git(LOCALHOST), GitSettings::default()] {
            let identity = settings.identity(None);
            assert_eq!(
                (identity.name.as_str(), identity.email.as_str()),
                (FALLBACK_NAME, FALLBACK_EMAIL)
            );
        }
        assert_eq!(
            own.config_args(),
            [
                "-c",
                "user.name=Mona Git",
                "-c",
                "user.email=mona@home.example"
            ]
        );
    }

    /// #1208: commits are signed when the owner's git is set to sign (`commit.gpgsign`, or
    /// SSH signing with `user.signingkey`), with their key: GnuPG's key for their git email
    /// when no key is named, as the commits' email may be another one of theirs.
    #[test]
    fn commits_are_signed_as_the_owners_git_signing_settings_say() {
        let parse = |text: &str| GitSettings::parse(text);
        let ssh = parse("gpg.format SSH\nuser.signingkey ~/.ssh/id_ed25519.pub\n");
        assert!(ssh.signs(), "SSH signing with a key signs");
        assert_eq!(ssh.identity(None).sign_arg(), "--gpg-sign");
        let off = parse("gpg.format ssh\nuser.signingkey key.pub\ncommit.gpgsign false\n");
        assert!(!off.signs(), "commit.gpgsign=false doesn't sign");
        assert_eq!(off.identity(None).sign_arg(), "--no-gpg-sign");

        // The last value set wins; a key alone is true; numbers count.
        assert!(parse("commit.gpgsign false\ncommit.gpgsign\n").signs());
        assert!(!parse("commit.gpgsign true\ncommit.gpgsign \n").signs());
        assert!(parse("commit.gpgsign 1").signs());
        assert!(!parse("commit.gpgsign 0").signs());
        assert!(
            !parse("user.signingkey ABC\n").signs(),
            "OpenPGP signs only when asked"
        );

        let gpg = parse("user.name Mona\nuser.email mona@home.example\ncommit.gpgsign yes\n");
        assert_eq!(
            gpg,
            GitSettings {
                name: Some("Mona".into()),
                email: Some("mona@home.example".into()),
                gpgsign: Some(true),
                format: None,
                signing_key: None,
            }
        );
        let user = octocat(json!([]));
        let identity = gpg.identity(Some(&user));
        assert_eq!(identity.email, "octo@example.com");
        assert_eq!(identity.sign_arg(), "--gpg-sign=mona@home.example");
        let keyed = parse("commit.gpgsign true\nuser.signingkey 0xABCDEF\n");
        assert_eq!(keyed.identity(None).sign_arg(), "--gpg-sign");
    }

    /// #1208: a task commit says which AI agent made it (Copilot as GitHub's co-author) and
    /// with which model, which its pull request's description reads back.
    #[test]
    fn ai_trailers_name_the_agent_and_model_and_the_model_reads_back() {
        let trailers = ai_trailers(Provider::Copilot, Some(" gpt-5.1\n`codex` "));
        assert_eq!(
            trailers,
            [
                "Co-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>",
                "AI-Model: gpt-5.1 codex",
            ]
        );
        let message = with_trailers("Subject\n\nBody.\n", &trailers);
        assert_eq!(
            message,
            "Subject\n\nBody.\n\nCo-authored-by: Copilot \
             <223556219+Copilot@users.noreply.github.com>\nAI-Model: gpt-5.1 codex"
        );
        assert_eq!(
            model_of(&format!("{message}\n")).as_deref(),
            Some("gpt-5.1 codex")
        );
        assert_eq!(model_of("Subject\n\nAI-Model: old\n\nRefs: a/b#1"), None);
        assert_eq!(
            ai_trailers(Provider::Claude, None),
            ["Co-authored-by: Claude <noreply@anthropic.com>"]
        );
        assert_eq!(with_trailers("Subject", &[]), "Subject");
    }
}
