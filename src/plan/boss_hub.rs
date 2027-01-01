//! The boss's GitHub client for one of its plan's pull requests: every call it makes to have
//! peers review or approve one goes to that pull request's own host, with the account that
//! reaches its repository (#4424).

use crate::github::GithubCredentials;
use crate::profile::Profile;
use crate::repo_account::{self, Cli};
use crate::tracker::GhApi;

/// How the boss reaches a pull request's repository.
pub(super) enum BossHub {
    /// With the account of a pull request step's own calls: the one the repository was
    /// connected to, else the profile's, when that is on the repository's host.
    Account(Box<GhApi>),
    /// With none on its host, or one whose token can't be read (gh signed it out, say): why no
    /// peer is asked, for the step's card. No other host's account stands in, as the same
    /// `owner/repo` there is another repository.
    NoAccount(String),
}

/// The boss's client for the pull requests of `slug` on `host`, as `profile` is signed in now.
pub(super) async fn boss_hub(profile: &Profile, host: &str, slug: &str) -> anyhow::Result<BossHub> {
    Ok(match boss_account(profile, host, slug).await? {
        BossAccount::Ready(creds) => BossHub::Account(Box::new(GhApi::new(creds))),
        BossAccount::Missing(why) | BossAccount::Unusable(why) => BossHub::NoAccount(why),
    })
}

/// The boss's account for a pull request's repository (see [`BossHub::Account`]).
pub(crate) enum BossAccount {
    Ready(GithubCredentials),
    /// It has none on the host, and says so.
    Missing(String),
    /// It has one there that can't be used now, and why.
    Unusable(String),
}

/// The boss's account for the pull requests of `slug` on `host`, as `profile` is signed in now.
pub(crate) async fn boss_account(
    profile: &Profile,
    host: &str,
    slug: &str,
) -> anyhow::Result<BossAccount> {
    let profile = profile.reload()?;
    let on_host = repo_account::github_account_for(&profile, host, slug)?
        .is_some_and(|(account_host, _)| account_host.eq_ignore_ascii_case(host));
    if !on_host {
        let why = format!("the boss isn't signed in to GitHub on {host}");
        return Ok(BossAccount::Missing(why));
    }
    let account = match repo_account::github_for(&profile, host, slug, &Cli::gh()).await {
        Ok(creds) => creds.with_token().await,
        Err(error) => Err(error),
    };
    let creds = match account {
        Ok(creds) => creds,
        Err(error) => {
            let why = format!("the boss can't use its GitHub account on {host}: {error:#}");
            return Ok(BossAccount::Unusable(crate::redact::redact(&why).0));
        }
    };
    anyhow::ensure!(
        creds.host.eq_ignore_ascii_case(host),
        "the boss's GitHub account is on {} now, not on {host}",
        creds.host
    );
    Ok(BossAccount::Ready(creds))
}
