//! Get started (#1151): one page of steps from a new install to the first plan on the
//! owner's repository. The web UI shows it while the agent has no linked repository or
//! shared folder (`GET /api/start`, ui/start.js); `proofkin start` walks through it in a
//! terminal, or without questions with `--repo owner/repo [--check NAME=COMMAND ...]`.
//! Nothing is signed in, linked or chosen until the owner asks for it.

use std::collections::BTreeMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::gh_auth::GhAccount;
use crate::profile::GithubAuth;
use crate::repo_account::RepoAccount;
use crate::shares::DATA_SHARE;
use crate::{Access, Profile, Provider};

/// The scopes Proofkin needs of the GitHub account's token: `repo` to clone, push branches
/// and open pull requests, `workflow` to push changes to GitHub Actions workflows.
pub const SCOPES: [&str; 2] = ["repo", "workflow"];

/// A step of Get started: done, or what's missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub id: &'static str,
    pub title: &'static str,
    /// Why it matters, in one line.
    pub why: &'static str,
    pub done: bool,
    /// What was done, or what's missing and how to do it.
    pub detail: String,
}

/// The GitHub account the profile uses (a digital worker's is its owner's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    pub user: String,
    pub host: String,
    /// Its token's scopes, as the GitHub CLI gives them; none when the GitHub CLI has no
    /// sign-in for it on this machine.
    pub scopes: Option<Vec<String>>,
}

/// A folder the profile shares besides its data folder, with its repository if it is a
/// linked repository's clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Folder {
    pub name: String,
    /// `owner/repo`.
    pub repo: Option<String>,
    pub checks: BTreeMap<String, String>,
}

/// What Get started knows of a profile and this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Facts {
    pub profile: String,
    /// The model providers signed in, as `proofkin doctor` checks them.
    pub providers: Vec<String>,
    pub github: Option<Account>,
    pub folders: Vec<Folder>,
    /// The owner chose this machine to run the work.
    pub here: bool,
    /// This machine's limits, in words.
    pub limits: String,
    /// The peers on the allowlist: the machines that may run the work besides this one.
    pub workers: Vec<String>,
    /// Invites still waiting for their machine.
    pub invites: usize,
    /// Lead sessions started.
    pub sessions: usize,
}

impl Facts {
    /// Get started shows while the agent has no linked repository or shared folder.
    pub fn show(&self) -> bool {
        self.folders.is_empty()
    }

    /// The steps in order, each done or saying what's missing.
    pub fn steps(&self) -> Vec<Step> {
        vec![
            self.provider(),
            self.github(),
            self.repository(),
            self.machines(),
            self.build(),
        ]
    }

    fn provider(&self) -> Step {
        let done = !self.providers.is_empty();
        Step {
            id: "provider",
            title: "Sign in a model provider",
            why: "A model does the work: Copilot, Claude or Codex, with your own account.",
            done,
            detail: if done {
                format!("Signed in: {}", self.providers.join(", "))
            } else {
                format!(
                    "No model provider is signed in: run proofkin auth login copilot --profile {} \
                     (or claude, codex)",
                    self.profile
                )
            },
        }
    }

    fn github(&self) -> Step {
        let (done, detail) = match &self.github {
            None => (
                false,
                format!(
                    "Not signed in to GitHub: pick an account of the GitHub CLI (proofkin github \
                     login --gh-user LOGIN --profile {})",
                    self.profile
                ),
            ),
            Some(Account {
                user,
                host,
                scopes: None,
            }) => (
                false,
                format!(
                    "{user} on {host} isn't signed in to the GitHub CLI on this machine: run gh \
                     auth login --hostname {host}"
                ),
            ),
            Some(Account {
                user,
                host,
                scopes: Some(scopes),
            }) => {
                let missing: Vec<&str> = SCOPES
                    .into_iter()
                    .filter(|scope| !scopes.iter().any(|s| s == scope))
                    .collect();
                if missing.is_empty() {
                    (
                        true,
                        format!("Signed in as {user} on {host}, with the scopes repo and workflow"),
                    )
                } else {
                    (
                        false,
                        format!(
                            "{user} on {host} lacks the scope{} {}: grant {} (gh auth refresh \
                             --hostname {host} --scopes {})",
                            if missing.len() == 1 { "" } else { "s" },
                            missing.join(" and "),
                            if missing.len() == 1 { "it" } else { "them" },
                            SCOPES.join(","),
                        ),
                    )
                }
            }
        };
        Step {
            id: "github",
            title: "Sign in to GitHub",
            why: "Proofkin clones your repository, pushes branches and opens pull requests as you.",
            done,
            detail,
        }
    }

    fn repository(&self) -> Step {
        let done = !self.folders.is_empty();
        let detail = if done {
            self.folders
                .iter()
                .map(|folder| {
                    let what = match &folder.repo {
                        Some(repo) => format!("{repo} as folder {}", folder.name),
                        None => format!("folder {}", folder.name),
                    };
                    if folder.checks.is_empty() {
                        format!("{what}, with no checks yet")
                    } else {
                        let names: Vec<&str> = folder.checks.keys().map(String::as_str).collect();
                        format!("{what}, checked with {}", names.join(", "))
                    }
                })
                .collect::<Vec<_>>()
                .join("; ")
        } else {
            "No repository linked and no folder shared: pick one of your GitHub repositories, \
             share a local folder, or make a new repository"
                .to_owned()
        };
        Step {
            id: "repository",
            title: "Link a repository",
            why: "The work happens in your repository, and its checks prove it.",
            done,
            detail,
        }
    }

    fn machines(&self) -> Step {
        let done = self.here || !self.workers.is_empty();
        let mut parts = Vec::new();
        if self.here {
            parts.push(format!("This machine ({})", self.limits));
        }
        if !self.workers.is_empty() {
            parts.push(format!("workers: {}", self.workers.join(", ")));
        }
        let mut detail = if done {
            parts.join("; ")
        } else {
            "Not chosen yet: run the work on this machine, or invite a worker".to_owned()
        };
        if self.invites > 0 {
            detail.push_str(&format!(
                "; {} invite{} waiting for {} machine",
                self.invites,
                if self.invites == 1 { " is" } else { "s are" },
                if self.invites == 1 { "its" } else { "their" },
            ));
        }
        Step {
            id: "machines",
            title: "Choose where work runs",
            why: "Checks build and test on a machine: this one, or a worker you invite.",
            done,
            detail,
        }
    }

    fn build(&self) -> Step {
        let done = self.sessions > 0;
        let linked = self.folders.iter().find(|f| f.repo.is_some());
        let detail = match (done, linked) {
            (true, _) => format!(
                "{} lead session{} started",
                self.sessions,
                if self.sessions == 1 { "" } else { "s" }
            ),
            (false, Some(folder)) => format!(
                "Say what you want to build: Lead opens on {} with your text",
                folder.name
            ),
            (false, None) => {
                "A lead works on a linked repository: link one first (step 3)".to_owned()
            }
        };
        Step {
            id: "build",
            title: "What do you want to build?",
            why: "Say it in your words: the lead drafts the first plan, and you approve it.",
            done,
            detail,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Choice {
    #[serde(default)]
    here: bool,
}

fn choice_path(profile: &Profile) -> PathBuf {
    profile.dir.join("start.json")
}

/// Whether the owner chose this machine to run the work.
pub fn here(profile: &Profile) -> bool {
    std::fs::read(choice_path(profile))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Choice>(&bytes).ok())
        .is_some_and(|choice| choice.here)
}

/// Saves whether the owner chose this machine to run the work.
pub fn set_here(profile: &Profile, here: bool) -> Result<()> {
    let path = choice_path(profile);
    let _lock = crate::store::FileLock::acquire(&path)?;
    crate::store::write_atomic(&path, &serde_json::to_vec_pretty(&Choice { here })?)
}

/// What Get started knows of `profile`, with the GitHub CLI's `accounts` on this machine.
pub fn facts(profile: &Profile, accounts: &[GhAccount]) -> Result<Facts> {
    let providers = [Provider::Copilot, Provider::Claude, Provider::Codex]
        .into_iter()
        .filter(|p| profile.is_configured(*p))
        .map(|p| p.to_string())
        .collect();
    let owner = match profile.config.owner {
        Some(_) => Some(profile.account_profile()?),
        None => None,
    };
    let github = owner
        .as_ref()
        .unwrap_or(profile)
        .config
        .github
        .as_ref()
        .map(|GithubAuth::Gh { user, host }| Account {
            user: user.clone(),
            host: host.clone(),
            scopes: accounts
                .iter()
                .find(|a| a.login.eq_ignore_ascii_case(user) && a.host == *host)
                .map(|a| a.scopes.clone()),
        });
    let repos = crate::github::RepoStore::load(&profile.repos_path())?.repos;
    let folders = profile
        .shares()?
        .shares
        .into_iter()
        .filter(|share| share.name != DATA_SHARE)
        .map(|share| Folder {
            repo: repos
                .iter()
                .find(|r| r.name == share.name)
                .map(|r| r.slug.clone()),
            name: share.name,
            checks: share.checks,
        })
        .collect();
    Ok(Facts {
        profile: profile.name.clone(),
        providers,
        github,
        folders,
        here: here(profile),
        limits: profile.config.effective_limits().summary(),
        workers: profile.trust()?.peers.into_iter().map(|p| p.name).collect(),
        invites: crate::invite::open_invites(profile)?.len(),
        sessions: crate::develop::Sessions::of(profile).list()?.len(),
    })
}

/// Prefer the repository's saved login if signed in, then the active one, then the first.
fn pick_account<'a>(
    accounts: &'a [GhAccount],
    host: &str,
    saved: Option<&str>,
) -> Option<&'a GhAccount> {
    accounts
        .iter()
        .filter(|a| a.host.eq_ignore_ascii_case(host))
        .min_by_key(|a| {
            let different = saved.is_some_and(|user| !user.eq_ignore_ascii_case(&a.login));
            (different, !a.active)
        })
}

/// A link refusal both Get started and Link repo can hand to Connect a repository.
#[derive(Debug, Serialize)]
pub(crate) struct ConnectInstead {
    reason: String,
    host: String,
    url: String,
    account: Option<String>,
    login_command: Option<String>,
    work: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_note: Option<String>,
}

impl std::fmt::Display for ConnectInstead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} Use Connect a repository in Settings with {}.",
            self.reason, self.url
        )?;
        if let Some(login) = &self.account {
            write!(
                f,
                " The GitHub CLI is signed in as {login} on {}.",
                self.host
            )?;
        } else if let Some(command) = &self.login_command {
            write!(f, " To sign in, run: {command}")?;
        }
        if let Some(note) = &self.work_note {
            write!(f, "\n{note}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConnectInstead {}

/// Check before looking up the profile's token or checking grants. `proofkin start` has
/// already listed the CLI's accounts; the web UI needs them only for another host.
pub(crate) async fn check_link_host(
    profile: &Profile,
    input: &str,
    accounts: Option<&[GhAccount]>,
) -> Result<()> {
    let Some(profile_host) = profile.github_host() else {
        return Ok(());
    };
    let (host, slug) = crate::github::parse_link(input, &profile_host)?;
    if host == profile_host {
        return Ok(());
    }
    let url = format!("https://{host}/{slug}");
    let repo = crate::repo_connect::recognize(&url)?;
    let listed;
    let accounts = match accounts {
        Some(accounts) => accounts,
        None => {
            listed = tokio::task::spawn_blocking(crate::github::gh_accounts).await?;
            &listed
        }
    };
    let work_accounts = crate::work_guard::WorkAccounts::or_strict(profile);
    let kept = work_accounts.kept_account(&repo);
    let host = repo.host;
    let saved = match kept {
        Some(RepoAccount::GhAuth { user }) => Some(user.as_str()),
        _ => None,
    };
    let account = pick_account(accounts, &host, saved).map(|a| a.login.clone());
    let offered = account.clone().map(|user| RepoAccount::GhAuth { user });
    // Connect defaults to keeping an existing connection, including a token.
    let work = work_accounts
        .reason_with_account(&host, kept.or(offered.as_ref()))
        .is_some();
    anyhow::bail!(ConnectInstead {
        reason: format!(
            "{slug} is on {host}. Link repo uses the profile's own GitHub account, \
             and profile '{}' is signed in on {profile_host}.",
            profile.name
        ),
        login_command: account
            .is_none()
            .then(|| format!("gh auth login --hostname {host}")),
        work_note: work.then(|| format!(
            "This work repository goes only to company-managed members. For its runs, \
             choose its own tracker on {host} (own) or disable tracking (off)."
        )),
        host,
        url,
        account,
        work,
    })
}

/// What `proofkin start` was asked to do.
#[derive(Debug, Default)]
pub struct StartArgs {
    /// The repository to link without questions (`owner/repo` or its URL).
    pub repo: Option<String>,
    /// The folder name to link it as (default: the repository's name).
    pub name: Option<String>,
    /// Its checks, as `NAME=COMMAND`.
    pub checks: Vec<String>,
}

/// `proofkin start`: does what's missing of Get started for profile `name` and shows its
/// steps. With a repository it asks nothing: it uses the GitHub CLI's active account on the
/// repository's host if the profile has no GitHub account, links the repository with its
/// checks (unless it is linked already), and runs the work on this machine unless the
/// profile has a worker or the owner chose already. Without one it asks in a terminal, and
/// only shows the steps otherwise.
pub async fn run(name: &str, args: StartArgs) -> Result<()> {
    let profile = Profile::open(name)?;
    let checks = crate::shares::parse_checks(&args.checks)?;
    let accounts = crate::github::gh_accounts();
    println!(
        "Get started with profile '{}': from a model sign-in to the first plan on your repository.",
        profile.name
    );
    if let Some(repo) = &args.repo {
        link(&profile, repo, args.name.as_deref(), checks, &accounts).await?;
        let facts = facts(&profile.reload()?, &accounts)?;
        if !facts.here && facts.workers.is_empty() {
            set_here(&profile, true)?;
            println!("Work runs on this machine ({}).", facts.limits);
        }
    } else if std::io::stdin().is_terminal() {
        ask_through(&profile, &accounts).await?;
    }
    let facts = facts(&profile.reload()?, &accounts)?;
    println!();
    for (n, step) in facts.steps().iter().enumerate() {
        let what = format!("{}. {}", n + 1, step.title);
        println!(
            "{}",
            crate::setup::report_line(step.done, &what, &step.detail)
        );
        println!("       {}", step.why);
    }
    if facts.folders.iter().any(|f| f.repo.is_some()) {
        let providers = if facts.providers.is_empty() {
            "copilot".to_owned()
        } else {
            facts.providers.join(",")
        };
        println!(
            "\nNext: start the web UI (proofkin --name {} --providers {providers} --ui) and say \
             what you want to build under Get started or on the Lead tab: the lead drafts the \
             first plan.",
            profile.name
        );
    }
    Ok(())
}

/// Links `repo` to `profile` with `checks`, first saving the GitHub CLI's account on its
/// host as the profile's if it has none. A repository linked already is left as it is.
async fn link(
    profile: &Profile,
    repo: &str,
    name: Option<&str>,
    checks: BTreeMap<String, String>,
    accounts: &[GhAccount],
) -> Result<()> {
    let signed_in = profile
        .config
        .github
        .as_ref()
        .map(|GithubAuth::Gh { host, .. }| host);
    let default_host = signed_in.map_or(crate::github::default_host(), String::as_str);
    let (host, slug) = crate::github::parse_link(repo, default_host)?;
    if signed_in.is_none() && profile.config.owner.is_none() {
        let account = pick_account(accounts, &host, None).with_context(|| {
            format!(
                "the GitHub CLI has no account on {host}: run gh auth login --hostname {host}, \
                 then proofkin start again"
            )
        })?;
        profile.set_github(&account.login, &account.host)?;
        println!(
            "GitHub: using the GitHub CLI's account {} on {}.",
            account.login, account.host
        );
    }
    let profile = profile.reload()?;
    let linked = crate::github::RepoStore::load(&profile.repos_path())?
        .repos
        .into_iter()
        .find(|r| r.host == host && r.slug.eq_ignore_ascii_case(&slug));
    if let Some(linked) = linked {
        println!("{slug} is linked already, as folder {}.", linked.name);
        return Ok(());
    }
    check_link_host(&profile, repo, Some(accounts)).await?;
    let (repo, _) = crate::github::link(&profile, repo, name, Access::WorkspaceWrite, checks)
        .await
        .with_context(|| format!("linking {slug}"))?;
    println!(
        "Linked {} as folder {} ({}), with a worktree per task.",
        repo.slug, repo.name, repo.branch
    );
    Ok(())
}

/// Asks the owner, in a terminal, for what Get started misses that can be done here.
async fn ask_through(profile: &Profile, accounts: &[GhAccount]) -> Result<()> {
    let facts = facts(profile, accounts)?;
    let steps = facts.steps();
    if !steps[0].done {
        println!("1. {}", steps[0].detail);
    }
    if facts.github.is_none() && profile.config.owner.is_none() {
        match pick_account(accounts, crate::github::default_host(), None) {
            Some(account) => {
                let question = format!(
                    "2. Use the GitHub CLI's account {} on {} for GitHub? [Y/n] ",
                    account.login, account.host
                );
                if yes(&question)? {
                    profile.set_github(&account.login, &account.host)?;
                }
            }
            None => {
                println!("2. Sign the GitHub CLI in first (gh auth login), then run this again.")
            }
        }
    }
    if facts.folders.is_empty() {
        let repo = ask("3. Repository to link (owner/repo; Enter to skip): ")?;
        if repo.is_empty() {
            println!(
                "   To make a new one from a starter, with its checks and CI: proofkin repo \
                 create NAME --starter node --profile {} (or python, go, dotnet, static, empty)",
                profile.name
            );
        } else {
            println!(
                "   Its checks prove the work: one NAME=COMMAND a line (test=cargo test), an \
                 empty line to end."
            );
            let mut lines = Vec::new();
            loop {
                let line = ask("   check: ")?;
                if line.is_empty() {
                    break;
                }
                lines.push(line);
            }
            let checks = crate::shares::parse_checks(&lines)?;
            link(&profile.reload()?, &repo, None, checks, accounts).await?;
        }
    }
    let facts = self::facts(&profile.reload()?, accounts)?;
    if !facts.here && facts.workers.is_empty() {
        println!("4. This machine's limits: {}", facts.limits);
        if yes("   Run the work on this machine? [Y/n] ")? {
            set_here(profile, true)?;
        } else {
            println!(
                "   Invite a worker instead: proofkin invite --profile {}",
                profile.name
            );
        }
    }
    Ok(())
}

fn ask(question: &str) -> Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}

fn yes(question: &str) -> Result<bool> {
    let answer = ask(question)?;
    Ok(answer.is_empty() || answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    /// Give just this test the account-listing fixture and a local stand-in for git clone.
    pub(crate) fn with_fake_gh(test: &str, run: impl AsyncFnOnce(&Path)) {
        const DIR: &str = "PROOFKIN_TEST_LINK_DIR";
        if let Some(dir) = std::env::var_os(DIR) {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(Box::pin(run(Path::new(&dir))));
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let launcher = |name: &str, windows: &str, unix: &str| {
            let path = dir
                .join(name)
                .with_extension(if cfg!(windows) { "cmd" } else { "" });
            fs::write(&path, if cfg!(windows) { windows } else { unix }).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        };
        fs::write(
            dir.join("gh.cjs"),
            include_str!("../tests/fixtures/tracker_gh.cjs"),
        )
        .unwrap();
        let gh = launcher(
            "gh",
            "@node \"%~dp0gh.cjs\" %*\r\n",
            "#!/bin/sh\nexec node \"$(dirname \"$0\")/gh.cjs\" \"$@\"\n",
        );
        let git = launcher(
            "git",
            "@echo off\r\nif \"%~1\"==\"clone\" (mkdir \"%~4\\.git\") else (echo main)\r\n",
            "#!/bin/sh\nif [ \"$1\" = clone ]; then mkdir -p \"$4/.git\"; else echo main; fi\n",
        );
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(DIR, dir)
            .env("PROOFKIN_HOME", dir)
            .env_remove("PROOFKIN_WORK_DIR")
            .env("PROOFKIN_GH", gh)
            .env("PROOFKIN_TEST_GH_LOCKS", dir.join("gh-locks"))
            .env("PROOFKIN_GIT", git)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{}{stdout}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn start_offers_connect_on_another_host_and_still_links_on_its_own() {
        with_fake_gh(
            "start::tests::start_offers_connect_on_another_host_and_still_links_on_its_own",
            async |dir| {
                let profile = Profile::open("alice").unwrap();
                profile.set_github("alice", "github.com").unwrap();
                let status = dir.join("auth-status.json");
                let mut hosts = json!({
                    "github.com": [{"state":"success", "login":"alice"}],
                    "corp.ghe.com": [{"state":"success", "login":"alice-corp"}]
                });
                let args = |repo: &str| StartArgs {
                    repo: Some(repo.into()),
                    ..StartArgs::default()
                };
                for signed_in in [true, false] {
                    if !signed_in {
                        hosts["corp.ghe.com"] = json!([]);
                    }
                    fs::write(&status, json!({"hosts": hosts}).to_string()).unwrap();
                    let error = run("alice", args("corp.ghe.com/acme/app"))
                        .await
                        .unwrap_err();
                    let connect = error.downcast_ref::<ConnectInstead>().unwrap();
                    assert_eq!(connect.url, "https://corp.ghe.com/acme/app");
                    assert!(connect.work);
                    let message = error.to_string();
                    assert!(message.contains("Connect a repository"));
                    assert!(message.contains("company-managed members"));
                    assert!(message.contains(if signed_in {
                        "alice-corp"
                    } else {
                        "gh auth login --hostname corp.ghe.com"
                    }));
                }
                assert!(!profile.repos_path().exists());
                run("alice", args("acme/app")).await.unwrap();
                let repos = crate::github::RepoStore::load(&profile.repos_path()).unwrap();
                let repo = repos.get("app").unwrap();
                assert_eq!(repo.host, "github.com");
                assert_eq!(repo.slug, "acme/app");
                assert_eq!(repo.branch, "main");
                assert!(profile.shares().unwrap().get("app").is_some());
            },
        );
    }

    #[test]
    fn another_spelling_of_the_profiles_host_links_as_its_own() {
        with_fake_gh(
            "start::tests::another_spelling_of_the_profiles_host_links_as_its_own",
            async |dir| {
                let hosts = json!({"github.com": [{"state":"success", "login":"alice"}]});
                fs::write(
                    dir.join("auth-status.json"),
                    json!({"hosts": hosts}).to_string(),
                )
                .unwrap();
                let args = |repo: &str| StartArgs {
                    repo: Some(repo.into()),
                    ..StartArgs::default()
                };
                let alice = Profile::open("alice").unwrap();
                for repo in [
                    "https://www.github.com/acme/app",
                    "https://GitHub.com/acme/app",
                    "https://GitHub.com/acme/web",
                    "WWW.GitHub.com/acme/api",
                ] {
                    run("alice", args(repo)).await.expect(repo);
                }
                assert_eq!(alice.reload().unwrap().github_host().unwrap(), "github.com");
                let repos = crate::github::RepoStore::load(&alice.repos_path()).unwrap();
                let linked: Vec<_> = repos
                    .repos
                    .iter()
                    .map(|r| (r.host.as_str(), r.slug.as_str()))
                    .collect();
                assert_eq!(
                    linked,
                    [
                        ("github.com", "acme/app"),
                        ("github.com", "acme/web"),
                        ("github.com", "acme/api")
                    ]
                );

                let bob = Profile::open("bob").unwrap();
                bob.set_github("bob-corp", "corp.ghe.com").unwrap();
                let error = run("bob", args("https://www.github.com/acme/app"))
                    .await
                    .unwrap_err();
                let connect = error.downcast_ref::<ConnectInstead>().unwrap();
                assert_eq!(connect.host, "github.com");
                assert_eq!(connect.url, "https://github.com/acme/app");
                assert_eq!(connect.account.as_deref(), Some("alice"));
                assert!(!connect.work);
            },
        );
    }

    fn account(scopes: Option<&[&str]>) -> Option<Account> {
        Some(Account {
            user: "octo".into(),
            host: "github.com".into(),
            scopes: scopes.map(|s| s.iter().map(|s| (*s).to_owned()).collect()),
        })
    }

    fn step<'a>(steps: &'a [Step], id: &str) -> &'a Step {
        steps.iter().find(|s| s.id == id).unwrap()
    }

    #[test]
    fn each_step_shows_its_missing_and_done_states() {
        let new = Facts {
            profile: "me".into(),
            limits: "tasks at once: 2".into(),
            invites: 1,
            ..Facts::default()
        };
        assert!(new.show());
        let steps = new.steps();
        let ids: Vec<&str> = steps.iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            ["provider", "github", "repository", "machines", "build"]
        );
        assert!(
            steps.iter().all(|s| !s.done && !s.why.is_empty()),
            "{steps:#?}"
        );
        let missing = |id| step(&steps, id).detail.clone();
        assert!(missing("provider").contains("proofkin auth login copilot --profile me"));
        assert!(missing("github").starts_with("Not signed in to GitHub"));
        assert!(missing("repository").contains("pick one of your GitHub repositories"));
        assert!(missing("repository").ends_with("or make a new repository"));
        assert!(missing("machines").contains("this machine, or invite a worker"));
        assert!(missing("machines").contains("1 invite is waiting for its machine"));
        assert!(missing("build").contains("link one first"));

        // GitHub: the GitHub CLI doesn't know the account, then it lacks a scope.
        let unknown = Facts {
            github: account(None),
            ..new.clone()
        };
        let detail = step(&unknown.steps(), "github").detail.clone();
        assert!(
            detail.contains("isn't signed in to the GitHub CLI"),
            "{detail}"
        );
        let lacking = Facts {
            github: account(Some(&["repo", "gist"])),
            ..new.clone()
        };
        let github = step(&lacking.steps(), "github").clone();
        assert!(!github.done);
        assert!(
            github.detail.contains("lacks the scope workflow"),
            "{}",
            github.detail
        );

        let checks = BTreeMap::from([("test".to_owned(), "cargo test".to_owned())]);
        let ready = Facts {
            providers: vec!["copilot".into()],
            github: account(Some(&["repo", "workflow", "read:org"])),
            folders: vec![Folder {
                name: "app".into(),
                repo: Some("acme/app".into()),
                checks,
            }],
            here: true,
            sessions: 1,
            ..new.clone()
        };
        assert!(!ready.show());
        let steps = ready.steps();
        assert!(steps.iter().all(|s| s.done), "{steps:#?}");
        let done = |id| step(&steps, id).detail.clone();
        assert_eq!(done("provider"), "Signed in: copilot");
        assert!(done("github").starts_with("Signed in as octo on github.com"));
        assert_eq!(
            done("repository"),
            "acme/app as folder app, checked with test"
        );
        assert!(done("machines").starts_with("This machine (tasks at once: 2)"));
        assert_eq!(done("build"), "1 lead session started");

        // A worker on the allowlist is a place to run too; a linked repository without a
        // session yet says where Lead opens.
        let worker = Facts {
            here: false,
            workers: vec!["laptop".into()],
            sessions: 0,
            ..ready
        };
        let steps = worker.steps();
        assert!(step(&steps, "machines").done);
        assert!(
            step(&steps, "machines")
                .detail
                .starts_with("workers: laptop")
        );
        assert!(!step(&steps, "build").done);
        assert!(step(&steps, "build").detail.contains("Lead opens on app"));
    }

    #[test]
    fn this_machine_is_chosen_only_when_the_owner_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "me").unwrap();
        assert!(!here(&profile));
        set_here(&profile, true).unwrap();
        assert!(here(&profile));
        set_here(&profile, false).unwrap();
        assert!(!here(&profile));
    }

    #[test]
    fn the_guide_exists_and_the_readme_links_it_first() {
        // A checkout may have Windows line endings.
        let guide = include_str!("../docs/get-started.md").replace("\r\n", "\n");
        assert!(guide.starts_with("# Use Proofkin on your repository in 10 minutes\n"));
        for step in [
            "proofkin auth login",
            "Get started",
            "proofkin start --profile me --repo owner/repo --check",
            "Invite a worker",
            "What do you want to build?",
        ] {
            assert!(guide.contains(step), "the guide doesn't say {step:?}");
        }
        let readme = include_str!("../README.md").replace("\r\n", "\n");
        let first_doc = readme.find("](docs/").unwrap();
        assert_eq!(
            readme.find("](docs/get-started.md)"),
            Some(first_doc),
            "the README links the guide before any other document"
        );
        assert!(first_doc < readme.find("## Install").unwrap());
        let develop = readme.find("\n## Develop Proofkin itself\n").unwrap();
        let quick = readme
            .find("\n### Quick start (Windows, after setup)\n")
            .unwrap();
        assert!(
            develop < quick,
            "the Quick start is under Develop Proofkin itself"
        );
        assert!(!readme.contains("\n## Quick start"));
    }
}
