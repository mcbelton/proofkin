//! GitHub's enterprise policies, in words (#1205). An organization's SAML single sign-on,
//! an IP allow list or an identity provider's conditional access policy, and the boundary
//! of an Enterprise Managed Users enterprise refuse requests that are otherwise fine: the
//! token is valid and the account has access. GitHub's answers (from git, the REST and
//! GraphQL APIs and the GitHub CLI) are recognized here and said in words, with what to do.
//! `proofkin doctor --profile` checks each linked repository for them, an agent tells its
//! peers what it found (their Peers list warns), and pushes, pull requests and merges say
//! the same words instead of GitHub's raw error.

use std::sync::LazyLock;

use async_trait::async_trait;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::{GithubCredentials, Repo, Transient};

/// A refusal of one of GitHub's enterprise policies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The organization enforces SAML single sign-on, and the token isn't authorized for it.
    Sso {
        /// "the `acme` organization", when GitHub named it.
        owner: Option<String>,
        /// GitHub's link that authorizes the token, when it gave one.
        link: Option<String>,
    },
    /// The organization's or enterprise's IP allow list doesn't list this machine's address.
    IpAllowList {
        owner: Option<String>,
        /// The address GitHub saw, when it said.
        ip: Option<String>,
    },
    /// The identity provider's conditional access policy refuses this machine's address.
    ConditionalAccess { ip: Option<String> },
    /// An Enterprise Managed User reaching a repository outside its enterprise.
    EnterpriseBoundary,
}

static OWNER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[`'‘’]([A-Za-z0-9][A-Za-z0-9_.-]*)[`'‘’] (organization|enterprise)").unwrap()
});
static SSO_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"https://[^\s"'<>]+/sso(\?[^\s"'<>]*)?"#).unwrap());
static IP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,3}(?:\.\d{1,3}){3}|[0-9A-Fa-f]*:[0-9A-Fa-f:]+) is not permitted").unwrap()
});
static OUTSIDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)outside (of )?(the|their|your|its|this) enterprise").unwrap()
});

impl Refusal {
    /// The policy refusal GitHub's `said` (an error from git, the API or the GitHub CLI) is,
    /// if it is one.
    pub fn of(said: &str) -> Option<Self> {
        let lower = said.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let owner = || {
            OWNER
                .captures(said)
                .map(|c| format!("the {} {}", &c[1], &c[2]))
        };
        let ip = || IP.captures(said).map(|c| c[1].to_owned());
        if has(&["saml", "single sign-on"])
            || (lower.contains("/sso") && lower.contains("authorization_request"))
        {
            return Some(Self::Sso {
                owner: owner(),
                link: SSO_LINK.find(said).map(|m| m.as_str().to_owned()),
            });
        }
        if has(&["conditional access"]) {
            return Some(Self::ConditionalAccess { ip: ip() });
        }
        if has(&[
            "ip allow list",
            "ip allowlist",
            "not permitted to access this resource",
        ]) {
            return Some(Self::IpAllowList {
                owner: owner(),
                ip: ip(),
            });
        }
        if has(&[
            "enterprise managed user",
            "managed user account",
            "managed users",
        ]) || OUTSIDE.is_match(said)
        {
            return Some(Self::EnterpriseBoundary);
        }
        None
    }

    /// The same refusal with GitHub's authorization `link` (from the `X-GitHub-SSO`
    /// header) when it didn't have one.
    fn with_link(self, header: Option<String>) -> Self {
        match self {
            Self::Sso { owner, link: None } => Self::Sso {
                owner,
                link: header,
            },
            other => other,
        }
    }

    /// Short, for a doctor line's label.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Sso { .. } => "SAML single sign-on",
            Self::IpAllowList { .. } => "IP allow list",
            Self::ConditionalAccess { .. } => "conditional access",
            Self::EnterpriseBoundary => "enterprise boundary",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sso { owner, link } => {
                let owner = owner.as_deref().unwrap_or("the organization");
                write!(
                    f,
                    "GitHub refused: {owner} requires SAML single sign-on, and this account's \
                     token isn't authorized for it. "
                )?;
                match link {
                    Some(link) => write!(
                        f,
                        "Open {link} signed in as the account, authorize the token, then try again"
                    ),
                    None => f.write_str(
                        "Authorize the token for the organization's single sign-on (proofkin \
                         doctor --profile <profile> shows GitHub's link), then try again",
                    ),
                }
            }
            Self::IpAllowList { owner, ip } => {
                let owner = owner.as_deref().unwrap_or("the organization");
                let address = ip
                    .as_deref()
                    .map_or("this machine's address".to_owned(), |ip| {
                        format!("this machine's address ({ip})")
                    });
                write!(
                    f,
                    "GitHub refused: {owner} has an IP allow list, and {address} isn't on it. \
                     Run the agent on a network it allows (e.g. over the VPN), or ask an owner \
                     to add the address"
                )
            }
            Self::ConditionalAccess { ip } => {
                let address = ip
                    .as_deref()
                    .map_or("this machine's address".to_owned(), |ip| {
                        format!("this machine's address ({ip})")
                    });
                write!(
                    f,
                    "GitHub refused: the identity provider's conditional access policy doesn't \
                     allow {address}. Run the agent on a network the policy allows (e.g. over \
                     the VPN), or ask your identity administrators"
                )
            }
            Self::EnterpriseBoundary => f.write_str(
                "GitHub refused: the account is an Enterprise Managed User, which can't \
                 contribute to repositories outside its enterprise. Link a repository inside \
                 the enterprise, or sign the profile in with an account that may contribute \
                 there (proofkin github login)",
            ),
        }
    }
}

/// `said` in words when it is a policy refusal; else `said` as it is.
pub fn in_words(said: &str) -> String {
    Refusal::of(said).map_or_else(|| said.to_owned(), |refusal| refusal.to_string())
}

/// What checking a linked repository on GitHub found: whether tasks can push branches
/// and open pull requests there, and in words what it found and, if not, what to do. An
/// agent tells its peers (see [`crate::shares::ShareInfo::github`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoCheck {
    pub ok: bool,
    pub said: String,
    /// The policy that refused, if one did (`SAML single sign-on`, `IP allow list`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    /// After a failure that passes in a moment ([`RepoCheck::passing`]): when its agent asks
    /// GitHub again by itself, in Unix milliseconds by its clock (#1600). None when it passed,
    /// or failed for what a person has to mend (signing in, a permission, a policy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again_at_ms: Option<u64>,
    /// It was checked with the account the repository's pushes and pull requests take
    /// ([`crate::repo_account::github_for`]): a pull request round of a peer waiting to upgrade
    /// goes only to a member whose check passed with it (#2898). Older agents don't say.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repo_account: bool,
}

impl RepoCheck {
    fn ok(said: String) -> Self {
        Self {
            ok: true,
            said,
            ..Self::default()
        }
    }

    fn problem(said: String) -> Self {
        Self {
            ok: false,
            said,
            ..Self::default()
        }
    }

    fn refused(refusal: Refusal) -> Self {
        Self {
            ok: false,
            said: refusal.to_string(),
            policy: Some(refusal.label().to_owned()),
            ..Self::default()
        }
    }

    /// What its peers see in their Peers list when it isn't ok.
    pub fn warning(&self) -> Option<String> {
        (!self.ok).then(|| self.said.clone())
    }

    /// The failure that passes in a moment it failed with, in the words of the GitHub CLI and
    /// of Proofkin's calls (see [`Transient`]): GitHub, or the network to it, failed for a
    /// moment, so asking again passes once they are back (#1600). None when it passed, or
    /// failed for what waiting doesn't mend: signing in, a permission, a policy, a repository
    /// the account can't see or only reads.
    pub(crate) fn passing(&self) -> Option<Transient> {
        if self.ok || self.policy.is_some() {
            return None;
        }
        Transient::of(&self.said)
    }
}

/// GitHub's answer to `gh api -i repos/<slug>`: whether the CLI succeeded, and what it
/// printed (the status line, headers and body; and its error).
#[derive(Debug, Clone, Default)]
pub struct GhAnswer {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Asks GitHub about a repository (the GitHub CLI with the profile's account; a fake in
/// tests).
#[async_trait]
pub trait RepoProbe: Send + Sync {
    async fn get_repo(&self, host: &str, slug: &str) -> anyhow::Result<GhAnswer>;
}

/// [`RepoProbe`] through the GitHub CLI with an account's token.
pub struct GhProbe(pub GithubCredentials);

#[async_trait]
impl RepoProbe for GhProbe {
    async fn get_repo(&self, host: &str, slug: &str) -> anyhow::Result<GhAnswer> {
        use anyhow::Context;
        let endpoint = format!("repos/{slug}");
        let out = self
            .0
            .with_gh(|mut cmd| {
                cmd.args(["api", "-i", &endpoint, "--hostname", host]);
                async move {
                    tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output())
                        .await
                        .map_err(|_| anyhow::anyhow!("GitHub didn't answer within 30 s"))?
                        .context("running the GitHub CLI (gh)")
                }
            })
            .await?;
        Ok(GhAnswer {
            success: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

/// The HTTP status, the `X-GitHub-SSO` header's authorization link and the JSON body of a
/// `gh api -i` answer.
fn parse_answer(stdout: &str) -> (Option<u16>, Option<String>, Value) {
    let text = stdout.replace("\r\n", "\n");
    let (head, body) = match text.split_once("\n\n") {
        Some((head, body)) if head.starts_with("HTTP/") => (head, body),
        _ => ("", text.as_str()),
    };
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok());
    let sso = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("x-github-sso") {
            return None;
        }
        let url = value.split_once("url=")?.1;
        Some(url.split([';', ' ']).next()?.trim().to_owned())
    });
    (
        status,
        sso,
        serde_json::from_str(body.trim()).unwrap_or(Value::Null),
    )
}

/// Whether `login` is an Enterprise Managed User's (`handle_shortcode`).
fn managed_user(login: &str) -> bool {
    login.contains('_')
}

/// Checks `user`'s access to `repo` on GitHub: write access, or GitHub's refusal for SAML
/// single sign-on (with its authorization link), an IP allow list or conditional access
/// policy, or the enterprise boundary; each said in words with what to do. A managed user
/// (Enterprise Managed Users) can read but not contribute to a public repository, and an
/// enterprise with managed users has no public repositories: such a repository is outside
/// its enterprise.
pub async fn check_repo(probe: &dyn RepoProbe, user: &str, repo: &Repo) -> RepoCheck {
    let slug = &repo.slug;
    let answer = match probe.get_repo(&repo.host, slug).await {
        Ok(answer) => answer,
        Err(error) => return RepoCheck::problem(format!("couldn't ask GitHub: {error:#}")),
    };
    let (status, sso_link, body) = parse_answer(&answer.stdout);
    let message = body["message"].as_str().unwrap_or_default();
    if !answer.success || status.is_some_and(|s| s >= 400) {
        let said = format!("{message}\n{}\n{}", answer.stderr, answer.stdout);
        if let Some(refusal) = Refusal::of(&said) {
            return RepoCheck::refused(refusal.with_link(sso_link));
        }
        let status = status.or_else(|| {
            let at = answer.stderr.find("(HTTP ")?;
            answer.stderr[at + 6..].get(..3)?.parse().ok()
        });
        return RepoCheck::problem(match status {
            Some(401) => format!(
                "GitHub refused {user}'s token: sign in again (gh auth login, then proofkin \
                 github login --gh-user {user} --profile <profile>)"
            ),
            Some(404) => format!(
                "{user} can't see {slug} on {}: ask for access to it, or check the linked \
                 name (proofkin repo list)",
                repo.host
            ),
            _ => {
                let said = answer.stderr.trim().trim_start_matches("gh: ");
                let said = if said.is_empty() { message } else { said };
                format!(
                    "GitHub answered: {}",
                    said.lines().next().unwrap_or_default()
                )
            }
        });
    }
    let permissions = &body["permissions"];
    let can = |p: &str| permissions[p].as_bool() == Some(true);
    let public = body["visibility"].as_str() == Some("public") || body["private"] == false;
    if managed_user(user) && public && !can("admin") {
        return RepoCheck::refused(Refusal::EnterpriseBoundary);
    }
    if can("admin") || can("maintain") || can("push") {
        RepoCheck::ok(format!(
            "{user} can push to {slug}; no single sign-on, IP allow list or enterprise refusal"
        ))
    } else {
        RepoCheck::problem(format!(
            "{user} can only read {slug}: ask a repository admin for write access, so tasks \
             can push branches and open pull requests"
        ))
    }
}

/// Checks a profile's linked repositories with its GitHub account: what an agent tells its
/// peers about its folders (see [`crate::agent::AgentConfig::github_policy`]).
#[async_trait]
pub trait GithubPolicy: Send + Sync {
    async fn check(&self, repo: &Repo) -> RepoCheck;
}

/// [`GithubPolicy`] with the account each repository's pushes take, through the GitHub CLI:
/// the one it was connected to, else the profile's ([`crate::repo_account::github_for`]). A
/// repository on Azure Repos is checked through the Azure CLI with the account it was
/// connected to (see [`azure_check`]).
pub struct ProfilePolicy(pub crate::profile::Profile);

#[async_trait]
impl GithubPolicy for ProfilePolicy {
    async fn check(&self, repo: &Repo) -> RepoCheck {
        use crate::repo_account::{Cli, OsCredentialStore, RepoHost};

        if RepoHost::of_host(&repo.host) == RepoHost::AzureRepos {
            return match self.0.account_profile() {
                Ok(owner) => {
                    let store = OsCredentialStore::new(owner.clone());
                    azure_check(&owner.dir, repo, &store, &Cli::az()).await
                }
                Err(error) => RepoCheck::problem(format!("{error:#}")),
            };
        }
        let cli = Cli::gh();
        let account =
            match crate::repo_account::github_for(&self.0, &repo.host, &repo.slug, &cli).await {
                Ok(creds) => creds.with_token().await,
                Err(error) => Err(error),
            };
        match account {
            Ok(creds) => {
                let user = creds.user.clone();
                RepoCheck {
                    repo_account: true,
                    ..check_repo(&GhProbe(creds), &user, repo).await
                }
            }
            Err(error) => RepoCheck::problem(format!("{error:#}")),
        }
    }
}

/// Checks `repo`, on Azure Repos, with the account it was connected to in the profile in
/// `profile_dir` (its token in `store`), through the Azure CLI (`cli`): the account its pushes
/// and pull requests take, so a pull request round of a peer waiting to upgrade may go to its
/// agent (#2898). Azure DevOps doesn't say whether an account may push: one that sees the
/// repository counts as one that does, as a push it refuses says so.
pub(crate) async fn azure_check(
    profile_dir: &std::path::Path,
    repo: &Repo,
    store: &dyn crate::repo_account::CredentialStore,
    cli: &crate::repo_account::Cli,
) -> RepoCheck {
    use crate::repo_access::RepoPermission;

    let linked = crate::repo_account::RepoRef {
        host: repo.host.clone(),
        slug: repo.slug.clone(),
    };
    let checked = match crate::repo_account::account_for(profile_dir, &linked, store, cli).await {
        Ok(checked) => checked,
        Err(error) => return RepoCheck::problem(format!("{error:#}")),
    };
    let login = checked.account.login();
    let check = if checked.reach.permission == RepoPermission::Write {
        RepoCheck::ok(format!("{login} can push to {} (Azure Repos)", repo.slug))
    } else {
        RepoCheck::problem(format!("{login} can't push to {} (Azure Repos)", repo.slug))
    };
    RepoCheck {
        repo_account: true,
        ..check
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;

    /// What GitHub answers, by repository: fake `gh api -i repos/<slug>` output.
    pub(crate) struct FakeGithub(pub BTreeMap<String, GhAnswer>);

    #[async_trait]
    impl RepoProbe for FakeGithub {
        async fn get_repo(&self, _host: &str, slug: &str) -> anyhow::Result<GhAnswer> {
            self.0
                .get(slug)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("no answer for {slug}"))
        }
    }

    pub(crate) fn refused(status: &str, headers: &str, message: &str) -> GhAnswer {
        GhAnswer {
            success: false,
            stdout: format!(
                "HTTP/2.0 {status}\r\nContent-Type: application/json\r\n{headers}\r\n{}",
                serde_json::json!({ "message": message, "documentation_url": "https://docs.github.com" })
            ),
            stderr: format!("gh: {message} (HTTP {})\n", &status[..3]),
        }
    }

    pub(crate) fn allowed(visibility: &str, push: bool) -> GhAnswer {
        GhAnswer {
            success: true,
            stdout: format!(
                "HTTP/2.0 200 OK\r\nContent-Type: application/json\r\n\r\n{}",
                serde_json::json!({
                    "full_name": "acme/app",
                    "visibility": visibility,
                    "private": visibility != "public",
                    "permissions": { "admin": false, "maintain": false, "push": push, "pull": true },
                })
            ),
            stderr: String::new(),
        }
    }

    pub(crate) const SSO_MESSAGE: &str = "Resource protected by organization SAML enforcement. \
         You must grant your OAuth token access to this organization.";
    pub(crate) const SSO_HEADER: &str = "X-Github-Sso: required; \
         url=https://github.com/orgs/acme/sso?authorization_request=A1B2C3\r\n";
    pub(crate) const IP_MESSAGE: &str = "Although you appear to have the correct authorization \
         credentials, the `acme` organization has an IP allow list enabled, and 203.0.113.9 is \
         not permitted to access this resource.";

    pub(crate) fn repo(slug: &str) -> Repo {
        Repo {
            name: slug.rsplit('/').next().unwrap().into(),
            slug: slug.into(),
            host: "github.com".into(),
            path: PathBuf::from(slug),
            branch: "main".into(),
        }
    }

    /// #1205: GitHub's refusals for SAML single sign-on (with the authorization link from
    /// its X-GitHub-SSO header), an IP allow list, conditional access and the enterprise
    /// boundary (a managed user on a public repository) are each said in words with what to
    /// do; write access and read-only access too.
    #[tokio::test]
    async fn repository_checks_say_sso_ip_allow_list_and_enterprise_boundary_refusals_in_words() {
        let github = FakeGithub(BTreeMap::from([
            (
                "acme/sso".into(),
                refused("403 Forbidden", SSO_HEADER, SSO_MESSAGE),
            ),
            ("acme/ip".into(), refused("403 Forbidden", "", IP_MESSAGE)),
            (
                "acme/cap".into(),
                refused(
                    "403 Forbidden",
                    "",
                    "Access to this resource is restricted by your identity provider's \
                     conditional access policy: 198.51.100.7 is not permitted",
                ),
            ),
            ("oss/lib".into(), allowed("public", false)),
            ("acme/app".into(), allowed("internal", true)),
            ("acme/docs".into(), allowed("private", false)),
            (
                "acme/gone".into(),
                refused("404 Not Found", "", "Not Found"),
            ),
        ]));
        let check = |user: &'static str, slug: &'static str| {
            let github = &github;
            async move { check_repo(github, user, &repo(slug)).await }
        };

        let sso = check("mona", "acme/sso").await;
        assert!(!sso.ok);
        assert_eq!(sso.policy.as_deref(), Some("SAML single sign-on"));
        assert_eq!(
            sso.said,
            "GitHub refused: the organization requires SAML single sign-on, and this account's \
             token isn't authorized for it. Open \
             https://github.com/orgs/acme/sso?authorization_request=A1B2C3 signed in as the \
             account, authorize the token, then try again"
        );

        let ip = check("mona", "acme/ip").await;
        assert_eq!(ip.policy.as_deref(), Some("IP allow list"));
        assert_eq!(
            ip.said,
            "GitHub refused: the acme organization has an IP allow list, and this machine's \
             address (203.0.113.9) isn't on it. Run the agent on a network it allows (e.g. over \
             the VPN), or ask an owner to add the address"
        );

        let cap = check("mona", "acme/cap").await;
        assert_eq!(cap.policy.as_deref(), Some("conditional access"));
        assert!(
            cap.said.contains(
                "conditional access policy doesn't allow this machine's address (198.51.100.7)"
            ),
            "{}",
            cap.said
        );

        let outside = check("mona_acme", "oss/lib").await;
        assert_eq!(outside.policy.as_deref(), Some("enterprise boundary"));
        assert!(
            outside
                .said
                .starts_with("GitHub refused: the account is an Enterprise Managed User"),
            "{}",
            outside.said
        );
        assert!(
            outside
                .said
                .contains("Link a repository inside the enterprise")
        );
        // For an account that isn't managed, the same repository is only read-only.
        let personal = check("mona", "oss/lib").await;
        assert!(!personal.ok && personal.policy.is_none(), "{personal:?}");

        let fine = check("mona_acme", "acme/app").await;
        assert!(fine.ok && fine.policy.is_none(), "{fine:?}");
        assert_eq!(
            fine.said,
            "mona_acme can push to acme/app; no single sign-on, IP allow list or enterprise refusal"
        );
        let read_only = check("mona", "acme/docs").await;
        assert!(
            !read_only.ok
                && read_only
                    .said
                    .contains("ask a repository admin for write access")
        );
        let gone = check("mona", "acme/gone").await;
        assert!(
            gone.said.contains("mona can't see acme/gone on github.com"),
            "{gone:?}"
        );
    }

    /// A GitHub that doesn't answer: the GitHub CLI's call to it timed out.
    struct Silent;

    #[async_trait]
    impl RepoProbe for Silent {
        async fn get_repo(&self, _host: &str, _slug: &str) -> anyhow::Result<GhAnswer> {
            anyhow::bail!("GitHub didn't answer within 30 s")
        }
    }

    /// #1600: a check that failed because GitHub, or the network to it, failed for a moment
    /// (a TLS handshake that timed out, a connection reset, a name that didn't resolve, a
    /// server error, no answer) passes in a moment, by #1588's classifier; one GitHub refused
    /// for signing in, a permission or a policy doesn't, nor one of a repository the account
    /// can't see or only reads.
    #[tokio::test]
    async fn checks_github_failed_for_a_moment_pass_but_sign_in_and_permission_refusals_do_not() {
        use crate::github::Transient::*;
        let unsent = |said: &str| GhAnswer {
            success: false,
            stdout: String::new(),
            stderr: format!("{said}\n"),
        };
        let github = FakeGithub(BTreeMap::from([
            (
                "acme/tls".into(),
                unsent(
                    r#"Get "https://api.github.com/repos/acme/tls": net/http: TLS handshake timeout"#,
                ),
            ),
            (
                "acme/reset".into(),
                unsent(
                    r#"Get "https://api.github.com/repos/acme/reset": read tcp 10.0.0.2:52914->140.82.112.6:443: read: connection reset by peer"#,
                ),
            ),
            (
                "acme/dns".into(),
                unsent(
                    "error connecting to api.github.com\ncheck your internet connection or \
                     https://githubstatus.com",
                ),
            ),
            (
                "acme/busy".into(),
                refused("502 Bad Gateway", "", "Bad Gateway"),
            ),
            (
                "acme/token".into(),
                refused("401 Unauthorized", "", "Bad credentials"),
            ),
            (
                "acme/denied".into(),
                refused(
                    "403 Forbidden",
                    "",
                    "Resource not accessible by integration",
                ),
            ),
            (
                "acme/sso".into(),
                refused("403 Forbidden", SSO_HEADER, SSO_MESSAGE),
            ),
            (
                "acme/gone".into(),
                refused("404 Not Found", "", "Not Found"),
            ),
            ("acme/docs".into(), allowed("private", false)),
            ("acme/app".into(), allowed("private", true)),
        ]));
        let mut passing = Vec::new();
        for slug in github.0.keys() {
            let check = check_repo(&github, "mona", &repo(slug)).await;
            passing.push((slug.as_str(), check.passing()));
        }
        assert_eq!(
            passing,
            [
                ("acme/app", None),
                ("acme/busy", Some(Server(502))),
                ("acme/denied", None),
                ("acme/dns", Some(NameNotResolved)),
                ("acme/docs", None),
                ("acme/gone", None),
                ("acme/reset", Some(Reset)),
                ("acme/sso", None),
                ("acme/tls", Some(TlsHandshake)),
                ("acme/token", None),
            ]
        );
        let silent = check_repo(&Silent, "mona", &repo("acme/app")).await;
        assert_eq!(silent.passing(), Some(Timeout), "{silent:?}");
    }

    /// The words also come from git's and the GraphQL API's own phrasing of the refusals,
    /// and a merge or GraphQL answer GitHub refuses says them.
    #[test]
    fn git_graphql_and_merge_refusals_are_said_in_words() {
        let git_sso = "remote: The `acme' organization has enabled or enforced SAML SSO. To access\n\
             remote: this repository, visit https://github.com/enterprises/acme/sso?authorization_request=XYZ\n\
             remote: and try your request again.\n\
             fatal: unable to access 'https://github.com/acme/app.git/': The requested URL returned error: 403";
        assert_eq!(
            Refusal::of(git_sso),
            Some(Refusal::Sso {
                owner: Some("the acme organization".into()),
                link: Some(
                    "https://github.com/enterprises/acme/sso?authorization_request=XYZ".into()
                ),
            })
        );
        assert_eq!(
            Refusal::of(
                "remote: Although you appear to have the correct authorization credentials, the \
                 `acme` enterprise has an IP allow list enabled, and your IP address is not \
                 permitted to access this resource."
            ),
            Some(Refusal::IpAllowList {
                owner: Some("the acme enterprise".into()),
                ip: None,
            })
        );
        assert_eq!(
            Refusal::of(
                "GraphQL: Enterprise Managed Users cannot create pull requests in repositories outside their enterprise (createPullRequest)"
            ),
            Some(Refusal::EnterpriseBoundary)
        );
        assert_eq!(Refusal::of("Pull Request has merge conflicts"), None);
        assert_eq!(in_words("could not resolve host"), "could not resolve host");

        // A merge GitHub refuses for a policy says so in words, and waiting doesn't help.
        let merge = crate::github::MergeRefusal::new(format!("{IP_MESSAGE} (HTTP 403)"));
        assert!(
            merge
                .said
                .starts_with("GitHub refused: the acme organization has an IP allow list")
        );
        assert_eq!(merge.passes(), None);
        // So does a GraphQL answer.
        let reply =
            crate::tracker::Reply::from_value(serde_json::json!({ "message": SSO_MESSAGE }));
        assert!(
            reply.errors[0]
                .message
                .contains("requires SAML single sign-on")
        );
    }

    /// #2898: a repository on Azure Repos is checked with the account it was connected to,
    /// through az, not GitHub's API: its pushes' account, so a drained round may go there.
    #[tokio::test]
    async fn an_azure_repository_is_checked_with_its_connected_account_through_az() {
        #[derive(Default)]
        struct Store(std::sync::Mutex<BTreeMap<String, String>>);
        impl crate::repo_account::CredentialStore for Store {
            fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
                Ok(self.0.lock().unwrap().get(key).cloned())
            }
            fn set(&self, key: &str, secret: &str) -> anyhow::Result<()> {
                self.0.lock().unwrap().insert(key.into(), secret.into());
                Ok(())
            }
            fn delete(&self, key: &str) -> anyhow::Result<()> {
                self.0.lock().unwrap().remove(key);
                Ok(())
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let profile =
            crate::profile::Profile::open_in(&tmp.path().join("profiles"), "agent").unwrap();
        profile.save().unwrap();
        let dir = tmp.path().join("az");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-az.cjs");
        std::fs::write(
            &script,
            include_str!("../tests/fixtures/azure_repos_az.cjs"),
        )
        .unwrap();
        std::fs::write(dir.join("state.json"), r#"{"prs":[]}"#).unwrap();
        let az =
            crate::repo_account::Cli::az_with_program("node", vec![script.display().to_string()]);
        let store = Store::default();
        let linked = Repo {
            host: "dev.azure.com".into(),
            ..repo("acme/app/app")
        };

        // Not connected yet: it says so, and it passes no repository-account check.
        let unconnected = azure_check(&profile.dir, &linked, &store, &az).await;
        assert!(!unconnected.ok, "{unconnected:?}");
        assert!(
            unconnected.said.contains("connect it first"),
            "{unconnected:?}"
        );

        let remote =
            crate::repo_account::RepoRef::from_remote("https://dev.azure.com/acme/app/_git/app")
                .unwrap();
        crate::repo_account::connect(
            &profile.dir,
            &remote,
            crate::repo_account::RepoAccount::AzureToken,
            Some("azure_pat_fixture"),
            &store,
            &az,
        )
        .await
        .unwrap();
        let check = azure_check(&profile.dir, &linked, &store, &az).await;
        assert!(check.ok, "{check:?}");
        assert!(check.repo_account, "{check:?}");
        assert!(
            check.said.contains("acme/app/app (Azure Repos)"),
            "{check:?}"
        );
    }
}
