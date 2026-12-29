//! Connect a repository on the owner's own peers on other machines (#2191), not only on their
//! digital workers: the member's side, and what the owner's side asks it.
//!
//! The owner's agent asks a member of the squad (or a worker they named) that is one of their
//! own peers ([`Members::ask`]) with a [`MemberAsk`]; the member's own agent answers it with
//! [`serve`], only for a peer its allowlist marks as its owner's own and grants full access:
//!
//! - [`MemberAsk::Check`]: whether it has the repository already, shared with the owner, as
//!   which folder, and if not, whether it could clone it (or share the clone it has): the
//!   account the owner's repository uses is signed in there (the
//!   Azure CLI as the same user, checked with `az account show`, or gh as the same account on
//!   the repository's host) and reaches the repository. Changes nothing.
//! - [`MemberAsk::Clone`]: clones it with that account, keeps it as the repository's account
//!   there, and shares the clone as the folder with the owner at full access, with pull request
//!   steps, as a digital worker's is (see [`crate::repo_new::hand_to_owner`]).
//! - [`MemberAsk::Has`]: the folder it has the repository in, if it shares it with the owner.
//! - [`MemberAsk::Checks`] and [`MemberAsk::Skill`]: save the checks kept and the skill on that
//!   folder. The checks' answer names each tool they need that is missing there, with its fix.
//!
//! Each refusal says why and what to run on that machine. No token is ever sent: the member
//! uses its own sign-in. A work repository (#2311, see [`crate::work_guard`]) a member clones
//! or shares only when its machine is company-managed.

use std::collections::BTreeMap;
use std::ffi::OsStr;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use super::linked_on;
use crate::github::Repo;
use crate::profile::{Profile, validate_name};
use crate::repo_account::{Checked, Cli, CredentialStore, RepoAccount, RepoHost, RepoRef};
use crate::repo_skill::FolderSkill;
use crate::{Access, EndpointId};

/// What the owner's agent asks a member that is one of the owner's own peers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MemberAsk {
    /// Whether it has the repository, or could clone it. Changes nothing.
    Check(CloneAsk),
    Clone(CloneAsk),
    /// The folder it has the repository in.
    Has {
        repo: RepoRef,
    },
    /// Saves `checks` (name to command) on the folder it has the repository in, beside the
    /// ones it has.
    Checks {
        repo: RepoRef,
        checks: BTreeMap<String, String>,
    },
    /// Saves the skill `text` for the folder it has the repository in.
    Skill {
        repo: RepoRef,
        text: String,
    },
}

impl MemberAsk {
    /// Whether it changes something on the member.
    pub fn changes(&self) -> bool {
        matches!(
            self,
            Self::Clone(_) | Self::Checks { .. } | Self::Skill { .. }
        )
    }
}

/// The repository to clone, as which folder, with which of the owner's accounts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneAsk {
    pub repo: RepoRef,
    pub folder: String,
    /// The account the owner's repository uses: a gh auth or az login account, which the member
    /// must have signed in as the same user.
    pub account: RepoAccount,
    /// On Azure DevOps, the tenant of the owner's az sign-in, for the `az login` to run there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    /// The owner's agent knows it as a work repository (#2311, see [`crate::work_guard`]), also
    /// when only the owner marks its account as a work account: a member that isn't
    /// company-managed doesn't get it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work: bool,
}

/// A member's answer: the folder it has the repository in (or would clone it as), and what it
/// did; or why it didn't, and what to run there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// It has the repository already, as `folder` (for [`MemberAsk::Check`], shared with the
    /// requester).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
    /// The branch its clone checked out (for [`MemberAsk::Check`], of a clone it has but
    /// doesn't share with the requester yet).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    /// What it did, a line each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl MemberAnswer {
    pub fn refused(why: impl Into<String>) -> Self {
        Self {
            error: Some(why.into()),
            ..Self::default()
        }
    }

    /// Without control characters, at most a few lines' worth each: a peer's words.
    pub fn plain(self) -> Self {
        Self {
            folder: self.folder.map(|f| plain(&f)),
            linked: self.linked,
            branch: plain(&self.branch),
            lines: self.lines.iter().take(20).map(|l| plain(l)).collect(),
            error: self.error.map(|e| plain(&e)),
        }
    }

    /// What it answered, or why it refused.
    pub fn into_result(self) -> Result<Self> {
        match self.error {
            Some(why) => Err(anyhow!(why)),
            None => Ok(self),
        }
    }
}

/// A peer's words without control characters, at most a few lines' worth.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(1000)
        .collect()
}

/// The owner's agent, as Connect a repository asks the owner's own peers.
#[async_trait::async_trait]
pub trait Members: Send + Sync {
    /// Asks the owner's own peer `peer`, by its allowlist name: its answer (which may refuse);
    /// an error when it can't be asked, saying why and what to do (it is offline, or runs an
    /// older release).
    async fn ask(&self, peer: &str, ask: MemberAsk) -> Result<MemberAnswer>;
}

/// Why a member that is offline isn't asked.
pub fn offline() -> anyhow::Error {
    anyhow!("it is offline: start its agent there, then Connect again")
}

/// Why a member that doesn't say it clones a repository for its owner isn't asked: it runs an
/// older release, or its agent doesn't serve peers' tasks.
pub fn older_release() -> anyhow::Error {
    anyhow!(
        "it doesn't clone a repository for you: start its agent there with --serve, on a \
         Proofkin release that does (upgrade an older one), then Connect again"
    )
}

/// The member that answers a [`MemberAsk`]: its own profile, and how it signs in.
pub struct Member<'a> {
    pub profile: &'a Profile,
    /// The CLI that signs in on the repository's host; `None`: gh or az, as the host needs.
    pub cli: Option<&'a Cli>,
    pub store: &'a dyn CredentialStore,
    /// What it clones instead of the repository's URL (tests clone a local one).
    pub clone_from: Option<&'a str>,
    /// The PATH its checks run with, to find the tools they need; `None`: this process's.
    pub tool_path: Option<&'a OsStr>,
}

/// Answers `ask` from `requester` on `member` (see the module's doc): only for a peer its
/// allowlist marks as its owner's own and grants full access. An error says why it didn't,
/// and what to run on this machine.
pub async fn serve(
    member: &Member<'_>,
    requester: &EndpointId,
    ask: &MemberAsk,
) -> Result<MemberAnswer> {
    let me = member.profile;
    let trust = me.trust()?;
    let entry = trust
        .get(requester)
        .with_context(|| format!("you aren't on {}'s allowlist", me.name))?;
    if !trust.owns(&crate::trust::Own::of(me), requester) {
        bail!(
            "{}'s allowlist doesn't mark you as its owner's own: run `proofkin peers own {} on \
             --profile {}` there, then Connect again",
            me.name,
            entry.name,
            me.name
        );
    }
    if entry.access != Access::Full {
        bail!(
            "{} gives you {} access, not full: run `proofkin peers allow {} --profile {} \
             --delegate --access full` there, then Connect again",
            me.name,
            entry.access,
            entry.id,
            me.name
        );
    }
    let shared = entry.shares.clone();
    match ask {
        MemberAsk::Check(clone) => {
            let (mut answer, _) = check(member, clone).await?;
            // A clone it doesn't share with the requester yet is shared by the clone stage.
            answer.linked &= answer.folder.as_ref().is_some_and(|f| shared.contains(f));
            Ok(answer)
        }
        MemberAsk::Clone(clone) => clone_it(member, requester, clone).await,
        MemberAsk::Has { repo } => {
            let folder = shared_clone(me, repo, &shared)?.map(|r| r.name);
            Ok(MemberAnswer {
                linked: folder.is_some(),
                folder,
                ..MemberAnswer::default()
            })
        }
        MemberAsk::Checks { repo, checks } => {
            let clone = has(me, repo, &shared)?;
            save_checks(member, &clone, checks.clone())
        }
        MemberAsk::Skill { repo, text } => {
            let clone = has(me, repo, &shared)?;
            let skill = FolderSkill::new(text)?;
            me.update_shares(|shares| shares.set_skill(&clone.name, Some(skill.clone())))?;
            crate::repo_skill::remove_draft(&me.dir, &clone.name)?;
            Ok(MemberAnswer {
                folder: Some(clone.name.clone()),
                linked: true,
                lines: vec![format!(
                    "saved the skill for folder {}: its model tasks follow it, unless their \
                     steps name skills of their own",
                    clone.name
                )],
                ..MemberAnswer::default()
            })
        }
    }
}

/// `me`'s clone of `repo`, if it shares it with the requester (`shared` names its folders).
fn shared_clone(me: &Profile, repo: &RepoRef, shared: &[String]) -> Result<Option<Repo>> {
    Ok(linked_on(me, repo)?.filter(|clone| shared.contains(&clone.name)))
}

/// [`shared_clone`], or why there is none.
fn has(me: &Profile, repo: &RepoRef, shared: &[String]) -> Result<Repo> {
    shared_clone(me, repo, shared)?.with_context(|| {
        format!(
            "{} doesn't share a clone of {repo} with you: OK the clone stage first",
            me.name
        )
    })
}

/// Whether `member` has `ask.repo` already (the answer's `linked`), or could clone it: the
/// folder is free, the account is signed in there and reaches it. The checked account, when
/// it would clone it. A work repository, by what this member knows or as the owner's agent says
/// (#2311), it neither clones nor shares on a machine that isn't company-managed.
async fn check(member: &Member<'_>, ask: &CloneAsk) -> Result<(MemberAnswer, Option<Checked>)> {
    let me = member.profile;
    let repo = &ask.repo;
    valid_repo(repo)?;
    crate::work_guard::check_clone(me, repo, ask.work)?;
    if let Some(clone) = linked_on(me, repo)? {
        let answer = MemberAnswer {
            folder: Some(clone.name),
            linked: true,
            branch: clone.branch,
            ..MemberAnswer::default()
        };
        return Ok((answer, None));
    }
    validate_name(&ask.folder).map_err(|_| {
        anyhow!("a folder name may only use letters, digits, '-', '_' and '.' (at most 64)")
    })?;
    let taken = crate::github::RepoStore::load(&me.repos_path())?
        .repos
        .iter()
        .any(|r| r.name == ask.folder)
        || me.shares()?.get(&ask.folder).is_some();
    if taken {
        bail!(
            "{} already has a folder '{}': pick another folder name",
            me.name,
            ask.folder
        );
    }
    let own_cli;
    let cli = match member.cli {
        Some(cli) => cli,
        None => {
            own_cli = Cli::for_host(repo.host_kind());
            &own_cli
        }
    };
    signed_in(cli, ask).await?;
    let checked = crate::repo_account::check_login(repo, ask.account.clone(), cli)
        .await
        .map_err(|e| anyhow!("{e:#}: fix it there, then Connect again"))?;
    let answer = MemberAnswer {
        folder: Some(ask.folder.clone()),
        ..MemberAnswer::default()
    };
    Ok((answer, Some(checked)))
}

/// Clones `ask.repo` on `member` once [`check`] passes, keeps its account there, and shares
/// the clone with `requester` as a digital worker's is shared with its owner.
async fn clone_it(
    member: &Member<'_>,
    requester: &EndpointId,
    ask: &CloneAsk,
) -> Result<MemberAnswer> {
    let me = member.profile;
    let (answer, checked) = check(member, ask).await?;
    let Some(checked) = checked else {
        // It has it already: the owner gets it as a digital worker's owner does.
        let folder = answer
            .folder
            .clone()
            .context("a linked clone has a folder")?;
        crate::repo_new::hand_to_owner(me, &folder, *requester)?;
        return Ok(answer);
    };
    let repo = &ask.repo;
    let creds = super::credentials(&checked, repo);
    let url = match member.clone_from {
        Some(url) => url.to_owned(),
        None => super::clone_url(repo, &creds)?,
    };
    let (clone, _) = crate::github::link_url(
        me,
        &creds,
        &url,
        &repo.host,
        &repo.slug,
        Some(&ask.folder),
        Access::Full,
        BTreeMap::new(),
    )
    .await
    .with_context(|| format!("cloning {repo} on {}", me.name))?;
    crate::repo_account::keep_login(&me.dir, repo, checked.account.clone(), member.store)?;
    crate::repo_new::hand_to_owner(me, &clone.name, *requester)?;
    Ok(MemberAnswer {
        folder: Some(clone.name),
        branch: clone.branch,
        ..MemberAnswer::default()
    })
}

/// Saves `checks` on `clone`'s folder beside the ones it has, and names each tool they need
/// that is missing or too old here, with its fix.
fn save_checks(
    member: &Member<'_>,
    clone: &Repo,
    checks: BTreeMap<String, String>,
) -> Result<MemberAnswer> {
    let checks = crate::shares::valid_checks(checks)?;
    if checks.is_empty() {
        bail!("there are no checks to save");
    }
    let (share, _, followed) = crate::workers::follow::update_shares(member.profile, |shares| {
        let mut all = shares
            .get(&clone.name)
            .map(|s| s.checks.clone())
            .unwrap_or_default();
        all.extend(checks.clone());
        shares.set_checks(&clone.name, all)?;
        shares
            .get(&clone.name)
            .cloned()
            .context("the folder is shared")
    })?;
    let mut lines = vec![format!(
        "folder {} has the checks {}",
        clone.name,
        share.checks.keys().cloned().collect::<Vec<_>>().join(", ")
    )];
    lines.extend(followed.told(member.profile));
    let path = member
        .tool_path
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    lines.extend(
        crate::check_tools::share_tools(&share, &path)
            .iter()
            .filter_map(crate::protocol::ShareTool::report),
    );
    Ok(MemberAnswer {
        folder: Some(clone.name.clone()),
        linked: true,
        lines,
        ..MemberAnswer::default()
    })
}

/// That the CLI on this machine has the account of `ask` signed in, or why not and what to
/// run here.
async fn signed_in(cli: &Cli, ask: &CloneAsk) -> Result<()> {
    let repo = &ask.repo;
    match (&ask.account, repo.host_kind()) {
        (RepoAccount::AzLogin { user }, RepoHost::AzureRepos) => {
            let login = match &ask.tenant {
                Some(tenant) if crate::repo_account::tenant_ok(tenant) => {
                    format!("az login --allow-no-subscriptions --tenant {tenant}")
                }
                _ => "az login --allow-no-subscriptions".to_owned(),
            };
            let shown = crate::repo_account::az_account(cli).await.map_err(|e| {
                anyhow!(
                    "the Azure CLI doesn't run there ({e:#}): install it with its azure-devops \
                     extension, run `{login}`, then Connect again"
                )
            })?;
            match shown {
                Some((signed, _)) if signed.eq_ignore_ascii_case(user) => Ok(()),
                Some((signed, _)) => bail!(
                    "az is signed in as {signed}, not {user}: run `{login}` there as {user}, \
                     then Connect again"
                ),
                None => {
                    bail!("az isn't signed in as {user}: run `{login}` there, then Connect again")
                }
            }
        }
        (RepoAccount::GhAuth { user }, RepoHost::Github) => {
            let host = &repo.host;
            let mut cmd = cli.command(&["auth", "token", "--user", user, "--hostname", host]);
            let out = cli.run(&mut cmd).await.map_err(|e| {
                anyhow!(
                    "the GitHub CLI doesn't run there ({e:#}): install it, run `gh auth login \
                     --hostname {host}` as {user}, then Connect again"
                )
            })?;
            if !out.status.success() || out.stdout.trim_ascii().is_empty() {
                bail!(
                    "gh isn't signed in to {host} as {user}: run `gh auth login --hostname \
                     {host}` there as {user}, then Connect again"
                );
            }
            Ok(())
        }
        (RepoAccount::GithubToken | RepoAccount::AzureToken, _) => bail!(
            "{repo} uses a token, which Proofkin doesn't send to other machines: connect it \
             with gh auth or az login to clone it there"
        ),
        _ => bail!("{repo} isn't reached with {}", ask.account.describe(repo)),
    }
}

/// That `repo` names a repository on GitHub or Azure Repos.
fn valid_repo(repo: &RepoRef) -> Result<()> {
    let host_ok = !repo.host.is_empty()
        && repo.host.len() <= 253
        && repo
            .host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
    let slug_ok = match repo.host_kind() {
        RepoHost::Github => crate::github::valid_repo_slug(&repo.slug),
        RepoHost::AzureRepos => {
            crate::repo_account::AzureRepo::of_linked(&repo.host, &repo.slug).is_ok()
        }
    };
    if !host_ok || !slug_ok {
        bail!("'{repo}' isn't a repository on GitHub or Azure Repos");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use serde_json::Value;

    use super::*;
    use crate::device::{DeviceFact, Facts, Management, Source};
    use crate::plan::SquadStore;
    use crate::repo_account::RepoAccounts;
    use crate::repo_connect::tests::{AZ_USER, NoStore, fake_az, fake_gh, origin, quiet};
    use crate::repo_connect::{Answer, Connector, Detail, Request, Stage};
    use crate::trust::TrustedPeer;

    /// One of the owner's own peers on another machine, as the tests fake it: its own profile,
    /// and the az or gh it signs in with there.
    struct FakePeer {
        profile: Profile,
        cli: Cli,
    }

    /// The owner's agent, as the tests fake it: it asks each of `peers` in this process, its
    /// ask and answer going through JSON as on the wire. A peer it hasn't is offline. Each ask
    /// is a line of `asked`: the peer, and the ask's kind.
    struct FakePeers {
        owner: EndpointId,
        peers: BTreeMap<String, FakePeer>,
        /// What the peers clone, standing in for the repository's URL.
        origin: String,
        /// The PATH the peers' checks run with: no tools.
        tools: PathBuf,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl Members for FakePeers {
        async fn ask(&self, peer: &str, ask: MemberAsk) -> Result<MemberAnswer> {
            let Some(on) = self.peers.get(peer) else {
                return Err(offline());
            };
            let sent: Value = serde_json::to_value(&ask)?;
            self.asked
                .lock()
                .unwrap()
                .push(format!("{peer} {}", sent["kind"].as_str().unwrap()));
            let ask: MemberAsk = serde_json::from_value(sent)?;
            let member = Member {
                profile: &on.profile,
                cli: Some(&on.cli),
                store: &NoStore,
                clone_from: Some(&self.origin),
                tool_path: Some(self.tools.as_os_str()),
            };
            let answer = serve(&member, &self.owner, &ask)
                .await
                .unwrap_or_else(|e| MemberAnswer::refused(format!("{e:#}")));
            Ok(serde_json::from_value(serde_json::to_value(answer)?)?)
        }
    }

    /// Allows `id` on `profile`'s allowlist as `name`, marked as its owner's own or not, with
    /// `access`.
    fn allow(profile: &Profile, name: &str, id: EndpointId, own: bool, access: Access) {
        profile
            .update_trust(|trust| {
                trust.allow(TrustedPeer {
                    name: name.into(),
                    id,
                    addrs: Default::default(),
                    can_delegate: true,
                    can_upgrade: false,
                    can_control: false,
                    paused: false,
                    tasks_per_hour: 10,
                    access,
                    shares: Vec::new(),
                    m365: None,
                    own,
                    github: None,
                    agents: Vec::new(),
                });
                Ok(())
            })
            .unwrap();
    }

    /// A machine's profile named `name` under `root`, with the owner `owner` on its allowlist
    /// as its own, at `access`: a company-managed machine, as its owner set it (#2311).
    fn machine(root: &Path, name: &str, owner: EndpointId, access: Access) -> Profile {
        let profile = Profile::open_in(root, name).unwrap();
        profile.save().unwrap();
        profile.set_device(Some(Management::Managed)).unwrap();
        allow(&profile, "boss", owner, true, access);
        profile
    }

    /// Keeps on `owner`'s allowlist that its peer `peer`'s hello told it is on a machine that
    /// is `management` (#2311).
    fn told(owner: &Profile, peer: &str, management: Management) {
        owner
            .update_trust(|trust| {
                let id = trust.get_by_name(peer).unwrap().id;
                let facts = Facts {
                    device: Some(DeviceFact {
                        management,
                        source: Source::Found,
                    }),
                    devbox: None,
                };
                trust.remember_device(&id, facts);
                Ok(())
            })
            .unwrap();
    }

    /// The fake az (see [`fake_az`]) in `dir`, signed in as `user` (none: not signed in) in
    /// tenant `contoso-tenant`, with Azure Repos' acme/app/app at `origin`.
    fn az_as(dir: &Path, user: Option<&str>, origin: &Path) -> Cli {
        let az = fake_az(dir);
        let state = serde_json::json!({
            "user": user,
            "tenant": "contoso-tenant",
            "prs": [],
            "origin": origin.join(".git").display().to_string(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        az
    }

    /// The fake gh (see [`fake_gh`]) logging in `dir`, with `signed_in` (`host` to `login` to
    /// token) instead of octo, when given.
    fn gh_in(dir: &Path, signed_in: Option<Value>) -> Cli {
        std::fs::create_dir_all(dir).unwrap();
        if let Some(signed_in) = signed_in {
            std::fs::write(dir.join("signed-in.json"), signed_in.to_string()).unwrap();
        }
        fake_gh(&dir.join("gh.jsonl"))
    }

    fn has_line(lines: &[String], line: &str) -> bool {
        lines.iter().any(|l| l == line)
    }

    /// A squad of the owner's own peers on other machines connects an Azure DevOps repository
    /// (#2191): the one whose az is signed in as the owner's user clones it with that account
    /// and shares it with the owner, one whose az isn't signed in is named with the `az login`
    /// to run there, one that is offline and another person's peer are named too, and the
    /// others go on. The checks and the skill are saved on the peer's folder, read from the
    /// owner's own copy, with the tools its checks lack there named. Connecting again clones
    /// it only on the peer that hadn't it, once it is signed in; the other keeps its folder.
    #[tokio::test]
    async fn a_squad_of_own_peers_clones_an_azure_devops_repository_where_az_is_signed_in_and_names_the_others()
     {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        // A work repository: the stages after the clone read the owner's own copy, on this
        // machine, which is company-managed (#2311).
        owner.set_device(Some(Management::Managed)).unwrap();
        let owner_id = iroh::SecretKey::generate().public();
        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        let az = az_as(&tmp.path().join("az"), Some(AZ_USER), &repo_dir);
        let peers_root = tmp.path().join("machines");
        let mut peers = BTreeMap::new();
        for (name, user) in [("devbox1", Some(AZ_USER)), ("devbox2", None)] {
            let profile = machine(&peers_root, name, owner_id, Access::Full);
            let cli = az_as(&tmp.path().join(format!("az-{name}")), user, &repo_dir);
            peers.insert(name.to_owned(), FakePeer { profile, cli });
        }
        for (name, own) in [
            ("devbox1", true),
            ("devbox2", true),
            ("devbox3", true),
            ("stranger", false),
        ] {
            let id = iroh::SecretKey::generate().public();
            allow(&owner, name, id, own, Access::ReadOnly);
        }
        // A work repository: the owner's own peers' hellos told they are company-managed.
        for name in ["devbox1", "devbox2", "devbox3"] {
            told(&owner, name, Management::Managed);
        }
        let mut squads = SquadStore::default();
        let members = ["devbox1", "devbox2", "devbox3", "stranger"];
        squads
            .set("build", members.map(str::to_owned).to_vec())
            .unwrap();
        squads.save(&owner.squads_path()).unwrap();
        let tools = tmp.path().join("no-tools");
        std::fs::create_dir_all(&tools).unwrap();
        let fake = FakePeers {
            owner: owner_id,
            peers,
            origin: repo_dir.display().to_string(),
            tools,
            asked: Mutex::new(Vec::new()),
        };
        let mut connector = Connector::new(&owner, owner_id, &NoStore, &az).with_members(&fake);
        connector.clone_from = Some(repo_dir.display().to_string());
        let request = Request {
            url: "https://dev.azure.com/acme/app/_git/app".into(),
            squad: Some("build".into()),
            ..Request::default()
        };
        let account = RepoAccount::AzLogin {
            user: AZ_USER.into(),
        };
        let (repo, _) = connector
            .connect_account(&request.url, account.clone(), None)
            .await
            .unwrap();
        let devbox1 = &fake.peers["devbox1"].profile;

        // Clone: it says who clones it and who can't, and why, and changes nothing.
        let found = connector
            .find(Stage::Clone, &request, None, "boss", &quiet())
            .await
            .unwrap();
        let not_signed_in = "devbox2: az isn't signed in as worker@example.com: run `az login \
                             --allow-no-subscriptions --tenant contoso-tenant` there, then \
                             Connect again";
        let offline = "devbox3: it is offline: start its agent there, then Connect again";
        assert_eq!(
            found.lines,
            [
                "dev.azure.com/acme/app/app (private): az login account worker@example.com \
                 reaches it and can read and write it",
                "devbox1: clone it there with its az login account worker@example.com and share \
                 it as folder app, with full access for you and pull request steps",
                "stranger (squad build) isn't a digital worker or one of your own peers, so it \
                 isn't cloned there: link it on its agent",
                not_signed_in,
                offline,
            ]
        );
        assert_eq!(
            found.ask.as_deref(),
            Some("Clone dev.azure.com/acme/app/app on devbox1 and share it there as folder app?")
        );
        assert!(devbox1.shares().unwrap().get("app").is_none());

        // Its OK clones it on devbox1 with devbox1's own az sign-in, shared with the owner.
        let done = connector
            .apply(Stage::Clone, &request, &Answer::default())
            .await
            .unwrap();
        assert_eq!(
            done.lines[0],
            "devbox1: cloned dev.azure.com/acme/app/app (main) and shared it as folder app."
        );
        assert!(has_line(&done.lines, not_signed_in), "{:?}", done.lines);
        assert!(has_line(&done.lines, offline), "{:?}", done.lines);
        let share = devbox1.shares().unwrap().get("app").cloned().unwrap();
        assert!(share.pull_requests && share.path.join("Makefile").is_file());
        let boss = devbox1.trust().unwrap().get(&owner_id).cloned().unwrap();
        assert!(boss.shares.contains(&"app".to_owned()) && boss.access == Access::Full);
        assert_eq!(
            RepoAccounts::load(&devbox1.dir).unwrap().get(&repo),
            Some(&account)
        );
        let devbox2 = &fake.peers["devbox2"].profile;
        assert!(devbox2.shares().unwrap().get("app").is_none());

        // Checks: read from the owner's own copy, as no digital worker has it, and saved on
        // devbox1's folder, naming the tools they need that devbox1 hasn't.
        let found = connector
            .find(Stage::Checks, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.ask.as_deref(),
            Some("Save the checks you keep on folder app of devbox1?")
        );
        let hasnt = "devbox2: hasn't cloned dev.azure.com/acme/app/app yet: OK the clone stage \
                     first";
        assert!(has_line(&found.lines, hasnt), "{:?}", found.lines);
        assert!(has_line(&found.lines, offline), "{:?}", found.lines);
        let kept = BTreeMap::from([("test".to_owned(), "npm test".to_owned())]);
        let answer = Answer {
            checks: Some(kept.clone()),
            ..Answer::default()
        };
        let done = connector
            .apply(Stage::Checks, &request, &answer)
            .await
            .unwrap();
        assert!(
            has_line(&done.lines, "devbox1: folder app has the checks test"),
            "{:?}",
            done.lines
        );
        assert!(
            done.lines
                .iter()
                .any(|l| l
                    .starts_with("devbox1: Node isn't installed: its test check will fail; fix: ")),
            "{:?}",
            done.lines
        );
        assert_eq!(devbox1.shares().unwrap().get("app").unwrap().checks, kept);

        // The skill, saved on devbox1's folder.
        let skill = "# App\nRun `npm test` before you commit.";
        let answer = Answer {
            text: Some(skill.into()),
            ..Answer::default()
        };
        let done = connector
            .apply(Stage::Skill, &request, &answer)
            .await
            .unwrap();
        assert!(
            done.lines[0].starts_with("devbox1: saved the skill for folder app"),
            "{:?}",
            done.lines
        );
        let saved = devbox1.shares().unwrap().get("app").unwrap().skill.clone();
        assert_eq!(saved.unwrap().text, skill);

        // The first plan runs on devbox1's folder.
        let found = connector
            .find(Stage::Plan, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(
            found.lines[0].starts_with("The discover playbook on devbox1's folder app:"),
            "{:?}",
            found.lines
        );

        // Connecting again, once devbox2's az is signed in: only devbox2 clones it.
        az_as(&tmp.path().join("az-devbox2"), Some(AZ_USER), &repo_dir);
        let found = connector
            .find(Stage::Clone, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert!(
            has_line(&found.lines, "devbox1: has it already, as folder app"),
            "{:?}",
            found.lines
        );
        assert_eq!(
            found.ask.as_deref(),
            Some("Clone dev.azure.com/acme/app/app on devbox2 and share it there as folder app?")
        );
        fake.asked.lock().unwrap().clear();
        connector
            .apply(Stage::Clone, &request, &Answer::default())
            .await
            .unwrap();
        assert!(devbox2.shares().unwrap().get("app").is_some());
        let asked = fake.asked.lock().unwrap().clone();
        assert_eq!(
            asked,
            ["devbox1 check", "devbox2 check", "devbox2 clone"],
            "devbox1 keeps its folder"
        );
        assert_eq!(devbox1.shares().unwrap().get("app").unwrap().checks, kept);
    }

    /// Named workers connect a GitHub repository (#2191): the digital worker clones it as
    /// before, and so does the owner's own peer whose gh has the same account signed in on
    /// the repository's host. A peer whose gh hasn't is named with the `gh auth login` to run
    /// there, and one that doesn't give the owner full access with the command that does. One
    /// that has it already, as another folder it doesn't share with the owner, shares that
    /// folder. The stages after the clone read the digital worker's clone, and save the checks
    /// on each worker's own folder.
    #[tokio::test]
    async fn named_workers_clone_a_github_repository_on_a_digital_worker_and_an_own_peer_with_the_same_gh_account()
     {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        let builder = owner.create_digital_worker("builder", None).unwrap();
        let owner_id = iroh::SecretKey::generate().public();
        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        let gh = gh_in(&tmp.path().join("gh"), None);
        let root = tmp.path().join("machines");
        let mut peers = BTreeMap::new();
        let nobody = Some(serde_json::json!({}));
        for (name, access, signed_in) in [
            ("laptop", Access::Full, None),
            ("desk", Access::Full, nobody),
            ("shared", Access::ReadOnly, None),
            ("tower", Access::Full, None),
        ] {
            let profile = machine(&root, name, owner_id, access);
            let cli = gh_in(&tmp.path().join(format!("gh-{name}")), signed_in);
            peers.insert(name.to_owned(), FakePeer { profile, cli });
            allow(
                &owner,
                name,
                iroh::SecretKey::generate().public(),
                true,
                access,
            );
        }
        let fake = FakePeers {
            owner: owner_id,
            peers,
            origin: repo_dir.display().to_string(),
            tools: tmp.path().to_path_buf(),
            asked: Mutex::new(Vec::new()),
        };
        // tower has it already, as folder shop, which it doesn't share with the owner.
        let tower = fake.peers["tower"].profile.clone();
        let creds = crate::github::GithubCredentials {
            user: "octo".into(),
            host: "github.com".into(),
            token: "gh-octo-token".into(),
        };
        let origin_url = repo_dir.display().to_string();
        crate::github::link_url(
            &tower,
            &creds,
            &origin_url,
            "github.com",
            "octo/app",
            Some("shop"),
            Access::Full,
            BTreeMap::new(),
        )
        .await
        .unwrap();
        let mut connector = Connector::new(&owner, owner_id, &NoStore, &gh).with_members(&fake);
        connector.clone_from = Some(repo_dir.display().to_string());
        let request = Request {
            url: "https://github.com/octo/app".into(),
            workers: ["builder", "laptop", "desk", "shared", "tower"]
                .map(str::to_owned)
                .to_vec(),
            ..Request::default()
        };
        let account = RepoAccount::GhAuth {
            user: "octo".into(),
        };
        let (repo, _) = connector
            .connect_account(&request.url, account.clone(), None)
            .await
            .unwrap();

        let found = connector
            .find(Stage::Clone, &request, None, "boss", &quiet())
            .await
            .unwrap();
        let shared_id = owner_id.to_string();
        assert_eq!(
            found.lines,
            [
                "github.com/octo/app (private): gh auth account octo reaches it and can read and \
                 write it"
                    .to_owned(),
                "builder: clone it and share it as folder app, with full access for you and pull \
                 request steps"
                    .to_owned(),
                "laptop: clone it there with its gh auth account octo and share it as folder app, \
                 with full access for you and pull request steps"
                    .to_owned(),
                "tower: has it already: share it as folder shop, with full access for you and \
                 pull request steps"
                    .to_owned(),
                "desk: gh isn't signed in to github.com as octo: run `gh auth login --hostname \
                 github.com` there as octo, then Connect again"
                    .to_owned(),
                format!(
                    "shared: shared gives you read-only access, not full: run `proofkin peers \
                     allow {shared_id} --profile shared --delegate --access full` there, then \
                     Connect again"
                ),
            ]
        );
        assert_eq!(
            found.ask.as_deref(),
            Some(
                "Clone github.com/octo/app on builder, laptop, tower and share it there as folder \
                 app?"
            )
        );
        let done = connector
            .apply(Stage::Clone, &request, &Answer::default())
            .await
            .unwrap();
        assert!(
            has_line(
                &done.lines,
                "tower: shared its clone of github.com/octo/app as folder shop."
            ),
            "{:?}",
            done.lines
        );
        let boss = tower.trust().unwrap().get(&owner_id).cloned().unwrap();
        assert_eq!(boss.shares, ["shop"]);
        assert!(tower.shares().unwrap().get("shop").unwrap().pull_requests);
        assert!(tower.shares().unwrap().get("app").is_none());
        let laptop = &fake.peers["laptop"].profile;
        for worker in [&builder, laptop] {
            let share = worker.shares().unwrap().get("app").cloned().unwrap();
            assert!(share.pull_requests && share.path.join("Makefile").is_file());
        }
        assert_eq!(
            RepoAccounts::load(&laptop.dir).unwrap().get(&repo),
            Some(&account)
        );
        assert!(
            fake.peers["desk"]
                .profile
                .shares()
                .unwrap()
                .get("app")
                .is_none()
        );

        // The digital worker's clone is read: the owner makes no copy of their own.
        let found = connector
            .find(Stage::Checks, &request, None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.ask.as_deref(),
            Some("Save the checks you keep on folder app of builder, laptop, tower?")
        );
        let Detail::Checks { workers, .. } = &found.detail else {
            panic!("the checks stage's detail");
        };
        let folders: Vec<(&str, &str)> = workers
            .iter()
            .map(|w| (w.worker.as_str(), w.folder.as_str()))
            .collect();
        assert_eq!(
            folders,
            [("builder", "app"), ("laptop", "app"), ("tower", "shop")]
        );
        assert!(!owner.dir.join(super::super::READING_DIR).exists());
        let kept = BTreeMap::from([("test".to_owned(), "make test".to_owned())]);
        let answer = Answer {
            checks: Some(kept.clone()),
            ..Answer::default()
        };
        connector
            .apply(Stage::Checks, &request, &answer)
            .await
            .unwrap();
        for worker in [&builder, laptop] {
            assert_eq!(worker.shares().unwrap().get("app").unwrap().checks, kept);
        }
        assert_eq!(tower.shares().unwrap().get("shop").unwrap().checks, kept);
    }

    /// Connect a repository with a squad leaves each member whose machine isn't company-managed
    /// out of a work repository, here one on Azure Repos (#2311), naming it and why: the owner's
    /// digital worker on this machine, which its owner set as personal, a peer whose hello told
    /// it is personal, and one whose hello told nothing of its machine, with what to run there.
    /// Only the managed peer is asked, and clones it. A squad of none but such members is
    /// refused, naming each. The stages after the clone leave the same members out and don't
    /// ask them: on this machine, not managed, they don't get the owner's own copy either, and
    /// say why; once it is managed, they read that copy and save the checks on the managed peer
    /// alone, naming the members left out, among them the digital worker its own setting makes
    /// personal.
    #[tokio::test]
    async fn repo_connect_leaves_out_personal_member() {
        let tmp = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(&tmp.path().join("profiles"), "boss").unwrap();
        owner.save().unwrap();
        owner.set_device(Some(Management::Personal)).unwrap();
        let builder = owner.create_digital_worker("builder", None).unwrap();
        let owner_id = iroh::SecretKey::generate().public();
        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        let az = az_as(&tmp.path().join("az"), Some(AZ_USER), &repo_dir);
        let root = tmp.path().join("machines");
        let mut peers = BTreeMap::new();
        for (name, told_it) in [
            ("devbox2", Some(Management::Managed)),
            ("belton-devbox-ai", Some(Management::Personal)),
            // Its hello told nothing of its machine, as an older release's does.
            ("laptop", None),
        ] {
            let profile = machine(&root, name, owner_id, Access::Full);
            let cli = az_as(
                &tmp.path().join(format!("az-{name}")),
                Some(AZ_USER),
                &repo_dir,
            );
            peers.insert(name.to_owned(), FakePeer { profile, cli });
            let id = iroh::SecretKey::generate().public();
            allow(&owner, name, id, true, Access::ReadOnly);
            if let Some(management) = told_it {
                told(&owner, name, management);
            }
        }
        let mut squads = SquadStore::default();
        let members = ["builder", "devbox2", "belton-devbox-ai", "laptop"];
        squads
            .set("build", members.map(str::to_owned).to_vec())
            .unwrap();
        let home = ["builder", "belton-devbox-ai"];
        squads
            .set("home", home.map(str::to_owned).to_vec())
            .unwrap();
        squads.save(&owner.squads_path()).unwrap();
        let tools = tmp.path().join("no-tools");
        std::fs::create_dir_all(&tools).unwrap();
        let fake = FakePeers {
            owner: owner_id,
            peers,
            origin: repo_dir.display().to_string(),
            tools,
            asked: Mutex::new(Vec::new()),
        };
        let mut connector = Connector::new(&owner, owner_id, &NoStore, &az).with_members(&fake);
        connector.clone_from = Some(repo_dir.display().to_string());
        let squad = |name: &str| Request {
            url: "https://dev.azure.com/acme/app/_git/app".into(),
            squad: Some(name.into()),
            ..Request::default()
        };
        let account = RepoAccount::AzLogin {
            user: AZ_USER.into(),
        };
        connector
            .connect_account(&squad("build").url, account, None)
            .await
            .unwrap();

        let work = "dev.azure.com/acme/app/app is a work repository (it is on Azure Repos): only \
                    managed machines get it";
        let personal = |name: &str| {
            format!(
                "{name}: a personal machine, so it isn't cloned there: work repositories stay on \
                 managed machines"
            )
        };
        let unknown = "laptop: a machine not known to be managed, so it isn't cloned there: work \
                       repositories stay on managed machines; if it is company-managed, run \
                       `proofkin agent device managed` there and start its agent again \
                       (upgrading an older release), then Connect again";
        let found = connector
            .find(Stage::Clone, &squad("build"), None, "boss", &quiet())
            .await
            .unwrap();
        assert_eq!(
            found.lines,
            [
                "dev.azure.com/acme/app/app (private): az login account worker@example.com \
                 reaches it and can read and write it"
                    .to_owned(),
                "devbox2: clone it there with its az login account worker@example.com and share \
                 it as folder app, with full access for you and pull request steps"
                    .to_owned(),
                work.to_owned(),
                personal("builder"),
                personal("belton-devbox-ai"),
                unknown.to_owned(),
            ]
        );
        assert_eq!(
            found.ask.as_deref(),
            Some("Clone dev.azure.com/acme/app/app on devbox2 and share it there as folder app?")
        );

        let done = connector
            .apply(Stage::Clone, &squad("build"), &Answer::default())
            .await
            .unwrap();
        assert_eq!(
            done.lines[0],
            "devbox2: cloned dev.azure.com/acme/app/app (main) and shared it as folder app."
        );
        for line in [personal("builder"), unknown.to_owned()] {
            assert!(has_line(&done.lines, &line), "{:?}", done.lines);
        }
        let devbox2 = &fake.peers["devbox2"].profile;
        assert!(devbox2.shares().unwrap().get("app").is_some());
        let left_out = [
            &builder,
            &fake.peers["belton-devbox-ai"].profile,
            &fake.peers["laptop"].profile,
        ];
        for member in left_out {
            assert!(
                member.shares().unwrap().get("app").is_none(),
                "{}",
                member.name
            );
        }
        let asked = fake.asked.lock().unwrap().clone();
        assert_eq!(
            asked,
            ["devbox2 check", "devbox2 check", "devbox2 clone"],
            "the members left out aren't asked"
        );

        let refused = connector
            .find(Stage::Clone, &squad("home"), None, "boss", &quiet())
            .await
            .unwrap_err();
        assert_eq!(
            format!("{refused:#}"),
            [
                work.to_owned(),
                personal("builder"),
                personal("belton-devbox-ai")
            ]
            .join("; ")
        );

        // The stages after the clone leave the same members out, and don't ask them. With only
        // devbox2 left, they would read the owner's own copy on this machine, which isn't
        // managed: refused too, saying why, and nothing is cloned here.
        fake.asked.lock().unwrap().clear();
        let refused = connector
            .find(Stage::Checks, &squad("build"), None, "boss", &quiet())
            .await
            .unwrap_err();
        assert_eq!(
            format!("{refused:#}"),
            "the stages after the clone read dev.azure.com/acme/app/app from a copy on this \
             machine, as only your peers have it: dev.azure.com/acme/app/app is a work \
             repository (it is on Azure Repos), and this is a personal machine: work \
             repositories stay on managed machines."
        );
        assert!(!owner.dir.join(crate::repo_connect::READING_DIR).exists());
        assert_eq!(*fake.asked.lock().unwrap(), ["devbox2 has"]);
        let refused = connector
            .find(Stage::Checks, &squad("home"), None, "boss", &quiet())
            .await
            .unwrap_err();
        assert!(
            format!("{refused:#}").starts_with(work),
            "a squad of none but such members: {refused:#}"
        );

        // On a managed machine, its digital worker set personal on its own: the stages read the
        // owner's own copy, name the members left out, and save the checks on devbox2 alone.
        owner.set_device(Some(Management::Managed)).unwrap();
        builder.set_device(Some(Management::Personal)).unwrap();
        fake.asked.lock().unwrap().clear();
        let found = connector
            .find(Stage::Checks, &squad("build"), None, "boss", &quiet())
            .await
            .unwrap();
        for line in [
            work.to_owned(),
            personal("builder"),
            personal("belton-devbox-ai"),
            unknown.to_owned(),
        ] {
            assert!(has_line(&found.lines, &line), "{:?}", found.lines);
        }
        assert_eq!(
            found.ask.as_deref(),
            Some("Save the checks you keep on folder app of devbox2?")
        );
        let kept = BTreeMap::from([("test".to_owned(), "npm test".to_owned())]);
        let answer = Answer {
            checks: Some(kept.clone()),
            ..Answer::default()
        };
        let done = connector
            .apply(Stage::Checks, &squad("build"), &answer)
            .await
            .unwrap();
        for line in [
            "devbox2: folder app has the checks test".to_owned(),
            personal("builder"),
        ] {
            assert!(has_line(&done.lines, &line), "{:?}", done.lines);
        }
        assert_eq!(devbox2.shares().unwrap().get("app").unwrap().checks, kept);
        assert!(builder.shares().unwrap().get("app").is_none());
        let asked = fake.asked.lock().unwrap().clone();
        assert!(
            asked.iter().all(|ask| ask.starts_with("devbox2 ")),
            "the members left out aren't asked: {asked:?}"
        );
    }

    /// A work repository's folder is never cloned on a machine that is personal or not known to
    /// be managed (#2311), whatever asks for it: the owner's agent asking whether it could clone
    /// one or to clone it (Connect a repository), also one only the owner's agent knows is one,
    /// as its account is a work account there; a link of one, here on a GitHub Enterprise host,
    /// on the machine itself (`proofkin repo link`, `proofkin start`, a digital worker's clone and
    /// a new repository's); and a new repository a peer asks it to link. Each refusal says why,
    /// and on a machine not known to be managed how to say it is, and nothing is cloned. A
    /// managed machine clones it, and a personal one still clones a personal repository.
    #[tokio::test]
    async fn work_folder_not_cloned_on_personal_or_unknown_member() {
        let tmp = tempfile::tempdir().unwrap();
        let owner_id = iroh::SecretKey::generate().public();
        let repo_dir = tmp.path().join("origin");
        std::fs::create_dir_all(&repo_dir).unwrap();
        origin(&repo_dir);
        let origin_url = repo_dir.display().to_string();
        let gh = gh_in(&tmp.path().join("gh"), None);
        let tools = tmp.path().join("no-tools");
        std::fs::create_dir_all(&tools).unwrap();
        let root = tmp.path().join("machines");
        let set_as = |name: &str, management: Option<Management>| {
            let profile = machine(&root, name, owner_id, Access::Full);
            profile.set_device(management).unwrap();
            profile
        };
        let laptop = set_as("laptop", Some(Management::Personal));
        // Its owner set nothing, and nothing found out what it is.
        let desk = set_as("desk", None);
        let devbox = set_as("devbox", Some(Management::Managed));
        let member = |profile| Member {
            profile,
            cli: Some(&gh),
            store: &NoStore,
            clone_from: Some(&origin_url),
            tool_path: Some(tools.as_os_str()),
        };
        let ask = CloneAsk {
            repo: RepoRef {
                host: "github.com".into(),
                slug: "octo/app".into(),
            },
            folder: "app".into(),
            account: RepoAccount::GhAuth {
                user: "octo".into(),
            },
            tenant: None,
            // Only the owner marks its account as a work account.
            work: true,
        };
        let creds = crate::github::GithubCredentials {
            user: "octo".into(),
            host: "contoso.ghe.com".into(),
            token: "ghe-octo-token".into(),
        };
        let new = crate::repo_new::LinkAsk {
            host: "contoso.ghe.com".into(),
            slug: "acme/new".into(),
            folder: "new".into(),
            starter: Default::default(),
            check: false,
        };
        let say_so = " If it is company-managed, say so: proofkin agent device managed --profile \
                      desk";
        for (me, machine, fix) in [
            (&laptop, "a personal machine", ""),
            (&desk, "a machine not known to be managed", say_so),
        ] {
            let refusal = |repo: &str, reason: &str| {
                format!(
                    "{repo} is a work repository ({reason}), and this is {machine}: work \
                     repositories stay on managed machines.{fix}"
                )
            };
            let told_so = refusal("github.com/octo/app", "the agent that asks for it says so");
            for asked in [MemberAsk::Check(ask.clone()), MemberAsk::Clone(ask.clone())] {
                let refused = serve(&member(me), &owner_id, &asked).await.unwrap_err();
                assert_eq!(format!("{refused:#}"), told_so, "{}", me.name);
            }
            let enterprise = "it is on GitHub Enterprise, contoso.ghe.com";
            let refused = crate::github::link_url(
                me,
                &creds,
                &origin_url,
                "contoso.ghe.com",
                "acme/app",
                Some("ghe"),
                Access::Full,
                BTreeMap::new(),
            )
            .await
            .unwrap_err();
            assert_eq!(
                format!("{refused:#}"),
                refusal("contoso.ghe.com/acme/app", enterprise)
            );
            let refused = crate::repo_new::check_link(me, None, &owner_id, &new)
                .await
                .unwrap_err();
            assert_eq!(
                format!("{refused:#}"),
                refusal("contoso.ghe.com/acme/new", enterprise)
            );
            let linked = crate::github::RepoStore::load(&me.repos_path()).unwrap();
            assert!(linked.repos.is_empty(), "{}", me.name);
            for folder in ["app", "ghe", "new"] {
                assert!(me.shares().unwrap().get(folder).is_none(), "{folder}");
                assert!(!me.repos_dir().join(folder).exists(), "{folder}");
            }
        }

        // A managed machine clones it, and a personal one a personal repository.
        let personal = CloneAsk {
            work: false,
            ..ask.clone()
        };
        for (me, ask) in [(&devbox, ask), (&laptop, personal)] {
            let answer = serve(&member(me), &owner_id, &MemberAsk::Clone(ask))
                .await
                .unwrap();
            assert_eq!(answer.folder.as_deref(), Some("app"), "{}", me.name);
            let share = me.shares().unwrap().get("app").cloned().unwrap();
            assert!(share.path.join("Makefile").is_file(), "{}", me.name);
        }
    }
}
