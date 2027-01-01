//! Work stays on company-managed machines (#2311): a work repository's folder, and work that
//! carries Microsoft 365 content, never go to a member whose machine is personal or not known to
//! be managed (see [`crate::device`]). Personal and open-source work goes to any member, as
//! before, with no setting needed.
//!
//! A repository is a work repository when it is connected with a work account (see
//! [`WorkAccounts::reason`]): it is on Azure Repos, on a GitHub host other than github.com
//! (GitHub Enterprise, such as a GHE.com host), or reached with a GitHub account its owner marks
//! as a work account (`proofkin github work`). Every other repository is personal.
//!
//! Where it holds:
//!
//! - every clone ([`check_clone`], in [`crate::github::link_url`]), whatever asks for it:
//!   Connect a repository, which also leaves such members out and names each one and why (see
//!   [`crate::repo_connect`]), a new repository on a worker (see [`crate::repo_new`]),
//!   `proofkin repo link`, or `proofkin join` (see [`crate::join`]);
//! - placement: a squad step in a work repository's folder, or one that carries Microsoft 365
//!   content, skips such members, and its card says why; one pinned to such a member fails,
//!   saying why (see [`crate::plan`]);
//! - the plan check, which refuses a step pinned to such a member.

use std::fmt;

use anyhow::{Result, bail};

use crate::device::Management;
use crate::profile::Profile;
use crate::repo_account::{Connected, RepoAccount, RepoAccounts, RepoHost, RepoRef, WorkAccount};

/// Why a work repository's folder doesn't go to a member whose machine isn't managed.
pub const WORK_REPOS_STAY: &str = "work repositories stay on managed machines";
/// Why Microsoft 365 content doesn't go to a member whose machine isn't managed.
pub const M365_STAYS: &str = "Microsoft 365 content stays on managed machines";

/// Why a repository is a work repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkReason {
    /// It is on Azure Repos.
    AzureRepos,
    /// It is on a GitHub host other than github.com: GitHub Enterprise, such as a GHE.com host.
    Enterprise { host: String },
    /// It is reached with a GitHub account its owner marks as a work account.
    Account(WorkAccount),
    /// It is connected with a token, which names no account, on a host where its owner marks
    /// this account as a work account.
    Token(WorkAccount),
    /// The agent that asks for its clone says it is one (see
    /// [`crate::repo_connect::member::CloneAsk::work`]).
    Told,
    /// What its owner keeps of its accounts can't be read, so it counts as one.
    Unreadable(String),
}

impl fmt::Display for WorkReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AzureRepos => f.write_str("it is on Azure Repos"),
            Self::Enterprise { host } => write!(f, "it is on GitHub Enterprise, {host}"),
            Self::Account(account) => write!(f, "its account {account} is a work account"),
            Self::Token(account) => write!(
                f,
                "its token names no account, and {account} on its host is a work account"
            ),
            Self::Told => f.write_str("the agent that asks for it says so"),
            Self::Unreadable(why) => write!(f, "its accounts can't be read: {why}"),
        }
    }
}

/// Why a repository on `host` is a work repository by its host alone: it is on Azure Repos, or
/// on a GitHub host other than github.com.
pub fn host_reason(host: &str) -> Option<WorkReason> {
    let host = host.trim();
    match RepoHost::of_host(host) {
        RepoHost::AzureRepos => Some(WorkReason::AzureRepos),
        RepoHost::Github if host.eq_ignore_ascii_case(crate::github::default_host()) => None,
        RepoHost::Github => Some(WorkReason::Enterprise {
            host: host.to_ascii_lowercase(),
        }),
    }
}

/// What tells which repositories a profile reaches with a work account (see
/// [`WorkAccounts::reason`]).
#[derive(Debug, Clone, Default)]
pub struct WorkAccounts {
    /// The GitHub accounts its owner marks as work accounts.
    marked: Vec<WorkAccount>,
    /// Each repository its owner connected, with its account (`repo-accounts.json`).
    connected: Vec<Connected>,
    /// The profile's GitHub account, its host and login: a GitHub repository on that host
    /// connected to none is reached with it.
    default: Option<(String, String)>,
    /// Why they can't be read, if they can't: then every repository counts as a work one.
    unreadable: Option<String>,
}

impl WorkAccounts {
    /// `profile`'s: the accounts its owner marks as work accounts and the repositories its
    /// owner connected (a digital worker's owner's), and its GitHub account, each as saved now.
    /// Fails when they can't be read.
    pub fn of(profile: &Profile) -> Result<Self> {
        let owner = profile.account_profile()?.reload()?;
        Ok(Self {
            connected: RepoAccounts::load(&owner.dir)?.accounts,
            default: owner.github_account(),
            marked: owner.config.work_accounts,
            unreadable: None,
        })
    }

    /// `profile`'s, as [`Self::of`] reads them; when they can't be read, every repository counts
    /// as a work repository, saying why, so the guard gets stricter, not looser.
    pub fn or_strict(profile: &Profile) -> Self {
        Self::of(profile).unwrap_or_else(|error| Self {
            unreadable: Some(format!("{error:#}")),
            ..Self::default()
        })
    }

    /// Why repository `slug` on `host` is a work repository: it is on Azure Repos or GitHub
    /// Enterprise, or it is reached with a work account, the account it is connected to or,
    /// connected to none on the profile's GitHub host, the profile's GitHub account. One
    /// connected with a token, which names no account, is one once an account on its host is
    /// marked as work, as its token may be that account's. None for a personal repository.
    pub fn reason(&self, host: &str, slug: &str) -> Option<WorkReason> {
        let connected = self.connected.iter().find(|c| {
            c.repo.host.eq_ignore_ascii_case(host) && c.repo.slug.eq_ignore_ascii_case(slug)
        });
        self.reason_with_account(host, connected.map(|c| &c.account))
    }

    /// The account Connect keeps for `repo`, matched exactly as [`RepoAccounts::get`] does;
    /// [`Self::reason`] ignores case.
    pub(crate) fn kept_account(&self, repo: &RepoRef) -> Option<&RepoAccount> {
        self.connected
            .iter()
            .find(|c| &c.repo == repo)
            .map(|c| &c.account)
    }

    /// The same check for an account Connect offers, without saving a connection.
    pub(crate) fn reason_with_account(
        &self,
        host: &str,
        account: Option<&RepoAccount>,
    ) -> Option<WorkReason> {
        if let Some(reason) = host_reason(host) {
            return Some(reason);
        }
        if let Some(why) = &self.unreadable {
            return Some(WorkReason::Unreadable(why.clone()));
        }
        let login = match account {
            Some(RepoAccount::GhAuth { user }) => user,
            Some(_) => {
                return self
                    .marked
                    .iter()
                    .find(|account| account.host.eq_ignore_ascii_case(host))
                    .cloned()
                    .map(WorkReason::Token);
            }
            None => match &self.default {
                Some((on, login)) if on.eq_ignore_ascii_case(host) => login,
                _ => return None,
            },
        };
        self.marked
            .iter()
            .find(|account| account.is(host, login))
            .cloned()
            .map(WorkReason::Account)
    }

    /// [`Self::reason`] for `repo`.
    pub fn reason_of(&self, repo: &RepoRef) -> Option<WorkReason> {
        self.reason(&repo.host, &repo.slug)
    }

    /// Whether the owner reaches repository `slug` on `host` with an account: one it is connected
    /// to, or the profile's GitHub account, on its host. True when that can't be read.
    pub(crate) fn reaches(&self, host: &str, slug: &str) -> bool {
        let on_host = |(on, _): &(String, String)| on.eq_ignore_ascii_case(host);
        self.unreadable.is_some()
            || self.default.as_ref().is_some_and(on_host)
            || self.connected.iter().any(|c| {
                c.repo.host.eq_ignore_ascii_case(host) && c.repo.slug.eq_ignore_ascii_case(slug)
            })
    }
}

/// A machine that is `management`, in words, when it gets no work that stays on managed
/// machines: "a personal machine", or "a machine not known to be managed". None for a managed
/// one.
pub fn not_managed(management: Management) -> Option<&'static str> {
    match management {
        Management::Managed => None,
        Management::Personal => Some("a personal machine"),
        Management::Unknown => Some("a machine not known to be managed"),
    }
}

/// That `repo` may be cloned on this machine for `profile` (#2311): a work repository (see
/// [`WorkAccounts::reason`], or one the agent that asks for it says is one, `told`) only where
/// the machine is company-managed for `profile` (see [`crate::device::management_of`]). Else
/// why not, and how to say the machine is managed when that isn't known. Fails too when what
/// `profile`'s owner keeps of the machine or its accounts can't be read.
pub fn check_clone(profile: &Profile, repo: &RepoRef, told: bool) -> Result<()> {
    let reason = WorkAccounts::of(profile)?
        .reason_of(repo)
        .or_else(|| told.then_some(WorkReason::Told));
    let Some(reason) = reason else {
        return Ok(());
    };
    let management = crate::device::management_of(profile)?;
    let Some(machine) = not_managed(management) else {
        return Ok(());
    };
    let fix = match management {
        Management::Unknown => format!(
            " If it is company-managed, say so: proofkin agent device managed --profile {}",
            profile.config.owner.as_deref().unwrap_or(&profile.name)
        ),
        _ => String::new(),
    };
    bail!("{repo} is a work repository ({reason}), and this is {machine}: {WORK_REPOS_STAY}.{fix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::GithubAuth;

    fn repo(host: &str, slug: &str) -> RepoRef {
        RepoRef {
            host: host.into(),
            slug: slug.into(),
        }
    }

    /// A repository on a GitHub host other than github.com, a GitHub Enterprise one such as a
    /// GHE.com host or a GitHub Enterprise Server, is a work repository whatever its account;
    /// one on github.com is personal unless its account is a work account.
    #[test]
    fn work_repo_from_ghe_host() {
        let accounts = WorkAccounts::default();
        for host in ["contoso.ghe.com", "GitHub.Contoso.com"] {
            let reason = accounts.reason(host, "acme/app");
            assert_eq!(
                reason,
                Some(WorkReason::Enterprise {
                    host: host.to_ascii_lowercase(),
                }),
                "{host}"
            );
            assert!(
                reason
                    .unwrap()
                    .to_string()
                    .starts_with("it is on GitHub Enterprise")
            );
        }
        for host in ["github.com", "GitHub.com"] {
            assert_eq!(accounts.reason(host, "acme/app"), None, "{host}");
        }
    }

    /// A repository on Azure Repos is a work repository whatever its account, as
    /// dev.azure.com names it or an organization's visualstudio.com, and Azure Repos has no
    /// account to mark as work.
    #[test]
    fn work_repo_from_azure_repos() {
        let accounts = WorkAccounts::default();
        for host in ["dev.azure.com", "acme.visualstudio.com"] {
            assert_eq!(
                accounts.reason(host, "acme/app/app"),
                Some(WorkReason::AzureRepos),
                "{host}"
            );
        }
        assert_eq!(
            accounts
                .reason_of(&repo("dev.azure.com", "acme/app/app"))
                .unwrap()
                .to_string(),
            "it is on Azure Repos"
        );
        let refused = WorkAccount::new("dev.azure.com", "alice").unwrap_err();
        assert!(
            refused.to_string().contains("there is no account to mark"),
            "{refused:#}"
        );
    }

    /// A repository on github.com is a work repository once the account it is reached with is
    /// marked as a work account: the account it is connected to, or, connected to none on the
    /// profile's GitHub host, the profile's own GitHub account. One connected with a token,
    /// which names no account, is one as soon as an account on its host is marked, as the token
    /// may be that account's. Others stay personal, as do all of them once it is unmarked. A
    /// digital worker goes by its owner's marks, and accounts that can't be read make every
    /// repository count as a work one.
    #[test]
    fn work_repo_from_account_marked_work() {
        let tmp = tempfile::tempdir().unwrap();
        let mut owner = Profile::open_in(tmp.path(), "alice").unwrap();
        owner.config.github = Some(GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        owner.save().unwrap();
        let worker = owner.create_digital_worker("builder", None).unwrap();
        let connected = |slug: &str, user: &str| Connected {
            repo: repo("github.com", slug),
            account: RepoAccount::GhAuth { user: user.into() },
        };
        let kept = RepoAccounts {
            accounts: vec![
                connected("contoso/app", "alice-contoso"),
                connected("alice/blog", "alice"),
                Connected {
                    repo: repo("github.com", "contoso/tokened"),
                    account: RepoAccount::GithubToken,
                },
            ],
        };
        std::fs::write(
            RepoAccounts::path(&owner.dir),
            serde_json::to_string(&kept).unwrap(),
        )
        .unwrap();
        let reasons = |profile: &Profile| {
            let accounts = WorkAccounts::of(profile).unwrap();
            [
                "contoso/app",
                "alice/blog",
                "contoso/tokened",
                "alice/notes",
            ]
            .map(|slug| accounts.reason("github.com", slug))
        };
        assert_eq!(reasons(&owner), [None, None, None, None], "none marked yet");

        let work = WorkAccount::new("github.com", " alice-contoso ").unwrap();
        assert!(owner.mark_work_account(&work, true).unwrap());
        assert!(!owner.mark_work_account(&work, true).unwrap(), "unchanged");
        let reason = WorkReason::Account(work.clone());
        let tokened = WorkReason::Token(work.clone());
        for profile in [&owner, &worker] {
            assert_eq!(
                reasons(profile),
                [Some(reason.clone()), None, Some(tokened.clone()), None]
            );
        }
        assert_eq!(
            reason.to_string(),
            "its account alice-contoso@github.com is a work account"
        );
        assert_eq!(
            tokened.to_string(),
            "its token names no account, and alice-contoso@github.com on its host is a work \
             account"
        );
        assert!(
            worker.mark_work_account(&work, false).is_err(),
            "its owner's"
        );

        // The profile's own account reaches the repositories connected to none.
        let own = WorkAccount::new("GitHub.com", "Alice").unwrap();
        assert!(owner.mark_work_account(&own, true).unwrap());
        let reason = |account: &WorkAccount| Some(WorkReason::Account(account.clone()));
        assert_eq!(
            reasons(&owner),
            [reason(&work), reason(&own), Some(tokened), reason(&own)]
        );

        assert!(owner.mark_work_account(&work, false).unwrap());
        assert!(owner.mark_work_account(&own, false).unwrap());
        assert_eq!(reasons(&owner), [None, None, None, None], "unmarked");

        std::fs::write(RepoAccounts::path(&owner.dir), "not json").unwrap();
        assert!(WorkAccounts::of(&owner).is_err());
        assert!(matches!(
            WorkAccounts::or_strict(&owner).reason("github.com", "alice/blog"),
            Some(WorkReason::Unreadable(_))
        ));
    }
}
