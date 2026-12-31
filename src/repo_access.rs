//! Issue #1207: a linked repository's clone is made with its agent's owner's GitHub account
//! (see [`crate::github`]), so sharing its folder could hand another person a repository
//! GitHub wouldn't show them. Another person's peer gets such a folder only as far as the
//! GitHub account it proved it signs in with (#1204) may read and write the repository, as
//! GitHub's `GET /repos/{slug}/collaborators/{login}/permission` counts it (as a
//! collaborator, through a team or through its organization):
//!
//! - sharing the folder with it (`proofkin peers allow --share`, the web UI and its API, and
//!   a connected worker linking a repository for a peer that controls it: see
//!   [`crate::repo_new::check_link`]) checks first, and is refused without read access or
//!   without a proven account;
//! - before a task or pull request step from it runs there, the check is made again when
//!   the last one is more than [`RECHECK_AFTER`] old;
//! - an account that can read but not write gets the folder read-only at most, and no pull
//!   request steps there;
//! - once, after the upgrade that brought these checks, the agent checks the folders already
//!   shared with other people's peers, and suspends those that fail with a feed item that
//!   says why.
//!
//! The owner's own peers aren't checked: whether a peer is, the one rule
//! [`TrustStore::owns`](crate::trust::TrustStore::owns) says (#1325) — its digital workers and
//! their owner, peers it marks as its own with
//! [`TrustedPeer::own`](crate::trust::TrustedPeer::own), among them the boss a machine invite
//! set the profile up for, and peers that proved one of the owner's own GitHub accounts,
//! unless the owner marks one as another person's (#1211). A typed GitHub login makes no peer
//! the owner's own. A refusal and a suspension say how to mark the peer as the owner's own
//! (`proofkin peers own NAME on`, or the web UI's Change…). An old key a successor statement
//! replaced is checked as its successor while it works as it. The last check of each peer and
//! repository is kept in the profile's `repo-access.json`: a folder whose last check failed
//! stays suspended for that peer until a check passes again, or the owner marks the peer as
//! their own.
//!
//! An allowlist saved before these checks marked no peer as the owner's own (#1308), so the
//! upgrade counts as the owner's own, once, each peer that already had a linked repository's
//! folder and that the owner hadn't marked as another person's, and checks only the others.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::github::Repo;
use crate::profile::Profile;
use crate::shares::{Share, ShareStore};
pub use crate::trust::Own;
use crate::trust::{ProvenGithub, TrustStore};

/// How old the last check may be before a task or pull request step makes it again.
pub const RECHECK_AFTER: Duration = Duration::from_secs(60 * 60);

/// How long the owner's own peers and account, once read from the profile, are used.
const OWN_FOR: Duration = Duration::from_secs(60);

/// What a GitHub account may do in a repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepoPermission {
    None,
    Read,
    Write,
}

impl RepoPermission {
    /// From the `permission` GitHub's collaborator permission API reports.
    pub fn from_github(permission: &str) -> Self {
        match permission {
            "admin" | "maintain" | "write" => Self::Write,
            "triage" | "read" => Self::Read,
            _ => Self::None,
        }
    }
}

/// Asks GitHub what an account may do in a repository.
#[async_trait::async_trait]
pub trait Permissions: Send + Sync {
    /// What account `login` on `host` may do in repository `slug` (`owner/repo`).
    async fn permission(&self, host: &str, slug: &str, login: &str) -> Result<RepoPermission>;
}

/// Asks with the profile's own GitHub account (see [`Profile::github`]).
struct ProfilePermissions {
    profile: Profile,
}

#[async_trait::async_trait]
impl Permissions for ProfilePermissions {
    async fn permission(&self, host: &str, slug: &str, login: &str) -> Result<RepoPermission> {
        let profile = self
            .profile
            .reload()
            .unwrap_or_else(|_| self.profile.clone());
        let creds = profile.github()?;
        if !creds.host.eq_ignore_ascii_case(host) {
            bail!(
                "profile '{}' uses a GitHub account on {}, not on {host}",
                profile.name,
                creds.host
            );
        }
        creds.collaborator_permission(slug, login).await
    }
}

/// The last check of what a peer's GitHub account may do in a linked repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub peer: EndpointId,
    pub host: String,
    /// The repository: `owner/repo`.
    pub repo: String,
    /// The account checked; absent when the peer had proven none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    pub permission: RepoPermission,
    /// Why the peer may not have the repository's folder, when it may not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// When, in milliseconds since the Unix epoch.
    pub checked_ms: u64,
}

impl Check {
    fn is_for(&self, peer: &EndpointId, repo: &Repo) -> bool {
        self.peer == *peer
            && self.host.eq_ignore_ascii_case(&repo.host)
            && self.repo.eq_ignore_ascii_case(&repo.slug)
    }

    /// Whether it checked the account the peer has proven now.
    fn current(&self, account: Option<&ProvenGithub>) -> bool {
        match (&self.login, account) {
            (None, None) => true,
            (Some(login), Some(account)) => login.eq_ignore_ascii_case(&account.login),
            _ => false,
        }
    }

    fn age(&self) -> Duration {
        Duration::from_millis(crate::check_history::now_ms().saturating_sub(self.checked_ms))
    }

    /// Why the peer (named `name`) may not have `repo`'s folder.
    fn why(&self, name: &str, repo: &Repo) -> String {
        self.why
            .clone()
            .unwrap_or_else(|| format!("{name}'s GitHub account can't read {}", shown(repo)))
    }
}

/// The checks made, as kept in the profile's `repo-access.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checks {
    /// The folders shared with other people's peers before these checks were checked once.
    #[serde(default)]
    pub upgraded: bool,
    /// The peers that had a linked repository's folder before these checks were counted as
    /// the owner's own once (see [`RepoAccess::upgrade`]).
    #[serde(default)]
    pub owners_marked: bool,
    /// The last check of each peer and repository.
    #[serde(default)]
    pub checks: Vec<Check>,
}

impl Checks {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::store::write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }

    /// Loads, changes and saves the checks under their lock.
    fn update(path: &Path, change: impl FnOnce(&mut Checks)) -> Result<()> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut checks = Self::load(path)?;
        change(&mut checks);
        checks.save(path)
    }

    /// The last check of `peer`'s access to `repo`.
    pub fn latest(&self, peer: &EndpointId, repo: &Repo) -> Option<&Check> {
        self.checks.iter().find(|c| c.is_for(peer, repo))
    }

    fn record(&mut self, check: Check) {
        self.checks.retain(|c| {
            !(c.peer == check.peer
                && c.host.eq_ignore_ascii_case(&check.host)
                && c.repo.eq_ignore_ascii_case(&check.repo))
        });
        self.checks.push(check);
    }
}

/// What another person's peer may have of a shared folder, as the last checks say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// The folder holds no linked repository, the peer is the owner's own, or its account
    /// may write each repository the folder holds.
    Granted,
    /// Its account may only read a repository the folder holds: the folder is read-only for
    /// it, without pull request steps.
    ReadOnly,
    /// Its account can't read a repository the folder holds, or it proved none: why.
    Suspended(String),
    /// Not checked yet (or the peer proved another account since).
    Unchecked,
}

impl Standing {
    /// Whether the peer may read the folder now.
    pub fn readable(&self) -> bool {
        matches!(self, Self::Granted | Self::ReadOnly)
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Granted => 0,
            Self::ReadOnly => 1,
            Self::Unchecked => 2,
            Self::Suspended(_) => 3,
        }
    }
}

/// Why a task or pull request step may not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub reason: String,
    /// The feed item, when this check suspended the folder for the peer.
    pub suspended: Option<String>,
}

impl Refused {
    fn because(reason: String) -> Self {
        Self {
            reason,
            suspended: None,
        }
    }
}

/// What the one-time check after the upgrade did (see [`RepoAccess::upgrade`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Upgraded {
    /// The peers it counted as the owner's own, marked so on the saved allowlist when it
    /// has the profile (the caller marks them on a running agent's).
    pub own: Vec<EndpointId>,
    /// The feed item that names them, when there are any.
    pub counted: Option<String>,
    /// A feed item for each folder it suspended.
    pub suspended: Vec<String>,
}

/// Checks other people's peers' GitHub access to the linked repositories shared with them.
pub struct RepoAccess {
    path: PathBuf,
    github: Arc<dyn Permissions>,
    own: OwnSource,
}

enum OwnSource {
    /// Read from the profile, at most every [`OWN_FOR`].
    Profile {
        profile: Box<Profile>,
        read: Mutex<Option<(Instant, Own)>>,
    },
    Fixed(Own),
}

impl RepoAccess {
    /// Asks GitHub with `profile`'s account, and keeps the checks in its
    /// `repo-access.json`.
    pub fn for_profile(profile: &Profile) -> Self {
        Self {
            path: profile.repo_access_path(),
            github: Arc::new(ProfilePermissions {
                profile: profile.clone(),
            }),
            own: OwnSource::Profile {
                profile: Box::new(profile.clone()),
                read: Mutex::new(None),
            },
        }
    }

    /// Asks `github`, and keeps the checks at `path`, for an owner whose own are `own`.
    pub fn new(path: PathBuf, github: Arc<dyn Permissions>, own: Own) -> Self {
        Self {
            path,
            github,
            own: OwnSource::Fixed(own),
        }
    }

    /// The owner's own besides the allowlist's marks (see [`TrustStore::owns`]), as the
    /// profile has them now.
    pub fn own(&self) -> Own {
        match &self.own {
            OwnSource::Fixed(own) => own.clone(),
            OwnSource::Profile { profile, read } => {
                let mut read = read.lock().unwrap();
                if let Some((at, own)) = read.as_ref()
                    && at.elapsed() < OWN_FOR
                {
                    return own.clone();
                }
                let own = Own::of(profile);
                *read = Some((Instant::now(), own.clone()));
                own
            }
        }
    }

    /// `live` with the GitHub accounts peers proved, the owner's own peers and accounts and
    /// those marked as other people's as the profile has them saved now (another process,
    /// like `proofkin peers own`, may have recorded one since the agent started).
    pub fn trust_now(&self, live: &TrustStore) -> TrustStore {
        let mut trust = live.clone();
        if let OwnSource::Profile { profile, .. } = &self.own
            && profile.trust_path().is_file()
            && let Ok(saved) = profile.trust()
        {
            trust.others = saved.others;
            for peer in &mut trust.peers {
                peer.own = saved.peers.iter().any(|s| s.id == peer.id && s.own);
            }
            trust.proven = saved.proven;
            trust.held = saved.held;
            trust.own_accounts = saved.own_accounts;
        }
        trust
    }

    /// Of `counted`, the peers [`Self::upgrade`] counted as the owner's own, those to mark on
    /// `live`, a running agent's allowlist: with a profile, those still marked there, as the
    /// owner may have taken a mark back since; without one, all of them.
    pub fn still_own(&self, live: &TrustStore, mut counted: Vec<EndpointId>) -> Vec<EndpointId> {
        if let OwnSource::Profile { .. } = &self.own {
            let saved = self.trust_now(live);
            counted.retain(|id| saved.get(id).is_some_and(|peer| peer.own));
        }
        counted
    }

    /// What a refusal or a suspension tells the owner to do if peer `name` is theirs.
    pub fn mark_own_hint(&self, name: &str) -> String {
        format!(
            "If {name} is yours, mark it as your own: proofkin peers own {name} on{} (in the web \
             UI: its Change…)",
            self.profile_flag()
        )
    }

    /// Whether `peer` is the owner's own (see [`TrustStore::owns`]), so its GitHub access
    /// isn't checked.
    pub fn owns(&self, trust: &TrustStore, peer: &EndpointId) -> bool {
        trust.owns(&self.own(), peer)
    }

    /// The checks made (none if they can't be read: then nothing counts as checked).
    pub fn checks(&self) -> Checks {
        Checks::load(&self.path).unwrap_or_else(|e| {
            eprintln!("could not read the repository access checks: {e:#}");
            Checks::default()
        })
    }

    fn save(&self, found: Vec<Check>, upgraded: bool) -> Result<()> {
        Checks::update(&self.path, |checks| {
            for check in found {
                checks.record(check);
            }
            checks.upgraded |= upgraded;
        })
    }

    /// Asks GitHub what `peer`'s proven account may do in `repo`. Err: GitHub didn't say.
    async fn ask(
        &self,
        trust: &TrustStore,
        peer: &EndpointId,
        name: &str,
        repo: &Repo,
    ) -> Result<Check, String> {
        let shown = shown(repo);
        let mut check = Check {
            peer: *peer,
            host: repo.host.clone(),
            repo: repo.slug.clone(),
            login: None,
            permission: RepoPermission::None,
            why: None,
            checked_ms: crate::check_history::now_ms(),
        };
        let account = match proven_on(trust, peer, name, repo) {
            Ok(account) => account,
            Err((why, login)) => {
                check.login = login;
                check.why = Some(why);
                return Ok(check);
            }
        };
        check.login = Some(account.login.clone());
        check.permission = self
            .github
            .permission(&repo.host, &repo.slug, &account.login)
            .await
            .map_err(|e| format!("{e:#}"))?;
        if check.permission == RepoPermission::None {
            check.why = Some(format!(
                "{name}'s GitHub account {} can't read {shown}",
                account.login
            ));
        }
        Ok(check)
    }

    /// Checks whether `peer` (named `name`) may have folder `folder`, which holds `repo`,
    /// and records the check. Ok: it may, with a note when only read-only; Err: why not.
    pub async fn check_folder(
        &self,
        trust: &TrustStore,
        peer: &EndpointId,
        name: &str,
        folder: &str,
        repo: &Repo,
    ) -> Result<Option<String>, String> {
        let check = self.ask(trust, peer, name, repo).await.map_err(|e| {
            format!(
                "couldn't check whether {name}'s GitHub account can read {}: {e}",
                shown(repo)
            )
        })?;
        let verdict = verdict(&check, name, folder, repo);
        self.save(vec![check], false).map_err(|e| {
            format!(
                "couldn't save the check of {name}'s access to {}: {e:#}",
                shown(repo)
            )
        })?;
        verdict
    }

    /// Before `peer` (named `name`) gets folder `folder` of `repo`, a repository that may not
    /// be made on GitHub yet: whether it proved a GitHub account on the repository's host,
    /// which [`Self::check_folder`] checks once the repository is made. Asks GitHub nothing
    /// and records nothing. Err: why not.
    pub fn check_account(
        &self,
        trust: &TrustStore,
        peer: &EndpointId,
        name: &str,
        folder: &str,
        repo: &Repo,
    ) -> Result<(), String> {
        proven_on(trust, peer, name, repo)
            .map(drop)
            .map_err(|(why, _)| format!("{why}, so it can't have folder {folder}"))
    }

    /// Before `peer` (named `name`), which had folders `before`, is granted `folders`:
    /// checks that it may have each one that holds one of the linked repositories `repos`,
    /// and records the checks. The owner's own peers aren't checked, nor a folder the peer
    /// already had whose last check of the same account passed. Ok: notes on the folders it
    /// gets only read-only; Err: why it can't have one.
    #[allow(clippy::too_many_arguments)]
    pub async fn check_grant(
        &self,
        trust: &TrustStore,
        peer: &EndpointId,
        name: &str,
        before: &[String],
        folders: &[String],
        shares: &ShareStore,
        repos: &[Repo],
    ) -> Result<Vec<String>, String> {
        if self.owns(trust, peer) {
            return Ok(Vec::new());
        }
        let account = trust.proven_github(peer);
        let checks = self.checks();
        let mut notes = Vec::new();
        for folder in folders {
            let Some(share) = shares.get(folder) else {
                continue;
            };
            for repo in exposed(share, repos) {
                let kept = checks.latest(peer, repo).filter(|c| {
                    before.contains(folder)
                        && c.current(account.as_ref())
                        && c.permission > RepoPermission::None
                });
                let note = match kept {
                    Some(check) => verdict(check, name, folder, repo)?,
                    None => self.check_folder(trust, peer, name, folder, repo).await?,
                };
                notes.extend(note);
            }
        }
        Ok(notes)
    }

    /// Before a task or pull request step (`pull_request`) from `peer` runs in `share`:
    /// unless the folder holds no linked repository or `peer` is the owner's own, checks
    /// again what its GitHub account may do in each repository the folder holds when the
    /// last check is more than [`RECHECK_AFTER`] old (or there is none), and refuses the
    /// work unless the account may read the repository, and a pull request step unless it
    /// may write. A refusal, and the suspension's feed item, say how to mark the peer as the
    /// owner's own (see [`Self::mark_own_hint`]).
    pub async fn gate(
        &self,
        trust: &TrustStore,
        peer: &EndpointId,
        share: &Share,
        repos: &[Repo],
        pull_request: bool,
    ) -> Result<(), Refused> {
        let peer = &entry(trust, peer);
        let exposed = exposed(share, repos);
        if exposed.is_empty() || self.owns(trust, peer) {
            return Ok(());
        }
        let name = peer_name(trust, peer);
        self.gate_checked(trust, peer, &name, share, exposed, pull_request)
            .await
            .map_err(|refused| {
                let hint = self.mark_own_hint(&name);
                Refused {
                    reason: format!("{}. {hint}", refused.reason),
                    suspended: refused.suspended.map(|text| format!("{text}. {hint}")),
                }
            })
    }

    /// [`Self::gate`] for another person's peer `peer` (named `name`), in `share`, which
    /// holds the linked repositories `exposed`.
    async fn gate_checked(
        &self,
        trust: &TrustStore,
        peer: &EndpointId,
        name: &str,
        share: &Share,
        exposed: Vec<&Repo>,
        pull_request: bool,
    ) -> Result<(), Refused> {
        let account = trust.proven_github(peer);
        let checks = self.checks();
        for repo in exposed {
            let shown = shown(repo);
            let last = checks
                .latest(peer, repo)
                .filter(|c| c.current(account.as_ref()));
            let check = match last.filter(|c| c.age() <= RECHECK_AFTER) {
                Some(check) => check.clone(),
                None => {
                    let mut check = self.ask(trust, peer, name, repo).await.map_err(|e| {
                        Refused::because(format!(
                            "couldn't check whether {name}'s GitHub account can still read \
                             {shown}: {e}"
                        ))
                    })?;
                    if check.permission == RepoPermission::None && check.login.is_some() {
                        match last {
                            Some(last) if last.permission > RepoPermission::None => {
                                check.why = Some(format!(
                                    "{name}'s GitHub account can no longer read {shown}"
                                ));
                            }
                            // Still can't: the same words as before.
                            Some(last) if last.why.is_some() => check.why = last.why.clone(),
                            _ => {}
                        }
                    }
                    self.save(vec![check.clone()], false).map_err(|e| {
                        Refused::because(format!(
                            "couldn't save the check of {name}'s access to {shown}: {e:#}"
                        ))
                    })?;
                    if check.permission == RepoPermission::None
                        && last.is_none_or(|c| c.permission > RepoPermission::None)
                    {
                        let why = check.why(name, repo);
                        return Err(Refused {
                            suspended: Some(format!(
                                "Suspended folder {} for {name}: {why}",
                                share.name
                            )),
                            reason: why,
                        });
                    }
                    check
                }
            };
            match check.permission {
                RepoPermission::None => return Err(Refused::because(check.why(name, repo))),
                RepoPermission::Read if pull_request => {
                    return Err(Refused::because(format!(
                        "{name}'s GitHub account can only read {shown}, so it gets no pull \
                         request steps there"
                    )));
                }
                RepoPermission::Read | RepoPermission::Write => {}
            }
        }
        Ok(())
    }

    /// What `peer` may have of `share` as the recorded `checks` say (see [`Standing`]).
    pub fn standing(
        &self,
        checks: &Checks,
        trust: &TrustStore,
        peer: &EndpointId,
        share: &Share,
        repos: &[Repo],
    ) -> Standing {
        let peer = &entry(trust, peer);
        let exposed = exposed(share, repos);
        if exposed.is_empty() || self.owns(trust, peer) {
            return Standing::Granted;
        }
        let account = trust.proven_github(peer);
        let mut standing = Standing::Granted;
        for repo in exposed {
            let here = match checks
                .latest(peer, repo)
                .filter(|c| c.current(account.as_ref()))
            {
                None => Standing::Unchecked,
                Some(check) => match check.permission {
                    RepoPermission::None => {
                        Standing::Suspended(check.why(&peer_name(trust, peer), repo))
                    }
                    RepoPermission::Read => Standing::ReadOnly,
                    RepoPermission::Write => Standing::Granted,
                },
            };
            if here.rank() > standing.rank() {
                standing = here;
            }
        }
        standing
    }

    /// Once, after the upgrade that brought these checks: counts as the owner's own each peer
    /// that already had a folder holding one of the linked repositories `repos` and that the
    /// owner hadn't marked as another person's (#1308), as `proofkin join` marks a new
    /// worker's boss. It does so once, also on an agent that ran these checks before. Then,
    /// also once, checks
    /// the folders already shared with other people's peers that hold one of `repos`, and
    /// returns a feed item for each one this suspends because its check fails. A check
    /// GitHub doesn't answer is left to the next task's (see [`RepoAccess::gate`]), and to
    /// the next start. Nothing is saved while no such folder is shared.
    pub async fn upgrade(
        &self,
        trust: &TrustStore,
        shares: &ShareStore,
        repos: &[Repo],
    ) -> Result<Upgraded> {
        let before = Checks::load(&self.path)?;
        let mut trust = trust.clone();
        let mut upgraded = Upgraded::default();
        if !before.owners_marked {
            let own = self.owners_before(&trust, shares, repos);
            if !own.is_empty() {
                if let OwnSource::Profile { profile, .. } = &self.own {
                    profile.update_trust(|saved| {
                        for id in &own {
                            saved.set_own(id, true);
                        }
                        Ok(())
                    })?;
                }
                let names: Vec<String> = own
                    .iter()
                    .filter_map(|id| trust.set_own(id, true))
                    .collect();
                upgraded.counted = Some(self.counted(&names));
                upgraded.own = own;
            }
            if !repos.is_empty() || !upgraded.own.is_empty() {
                Checks::update(&self.path, |checks| checks.owners_marked = true)?;
            }
        }
        if before.upgraded {
            return Ok(upgraded);
        }
        let trust = &trust;
        let mut found: Vec<Check> = Vec::new();
        let mut shared = false;
        let mut unanswered = false;
        for peer in trust.peers.iter().filter(|p| p.can_delegate) {
            if self.owns(trust, &peer.id) {
                continue;
            }
            let account = trust.proven_github(&peer.id);
            for folder in &peer.shares {
                let Some(share) = shares.get(folder) else {
                    continue;
                };
                let mut why = None;
                for repo in exposed(share, repos) {
                    shared = true;
                    // A check made before this (its folder already suspended, or not) says
                    // nothing new.
                    if before
                        .latest(&peer.id, repo)
                        .is_some_and(|c| c.current(account.as_ref()))
                    {
                        continue;
                    }
                    let check = match found.iter().find(|c| c.is_for(&peer.id, repo)) {
                        Some(check) => check.clone(),
                        None => match self.ask(trust, &peer.id, &peer.name, repo).await {
                            Ok(check) => {
                                found.push(check.clone());
                                check
                            }
                            Err(e) => {
                                eprintln!(
                                    "could not check whether {}'s GitHub account can read {}: \
                                     {e}",
                                    peer.name,
                                    shown(repo)
                                );
                                unanswered = true;
                                continue;
                            }
                        },
                    };
                    if check.permission == RepoPermission::None && why.is_none() {
                        why = Some(check.why(&peer.name, repo));
                    }
                }
                if let Some(why) = why {
                    upgraded.suspended.push(format!(
                        "Suspended folder {folder} for {}: {why}. {}",
                        peer.name,
                        self.mark_own_hint(&peer.name)
                    ));
                }
            }
        }
        if shared {
            self.save(found, !unanswered)?;
        }
        Ok(upgraded)
    }

    /// The peers [`Self::upgrade`] counts as the owner's own: each not marked so, nor as
    /// another person's, that the owner's own aren't otherwise (see [`TrustStore::owns`]) and
    /// that may delegate tasks in a folder holding one of `repos`. (The peers v0.55.1's
    /// `proofkin join` recorded are marked as the allowlist loads: see
    /// [`TrustStore::load`].)
    fn owners_before(
        &self,
        trust: &TrustStore,
        shares: &ShareStore,
        repos: &[Repo],
    ) -> Vec<EndpointId> {
        let own = self.own();
        trust
            .peers
            .iter()
            .filter(|entry| !entry.own && !trust.is_other_person(&entry.id))
            .filter(|entry| {
                // A peer paused until it proves its GitHub account again keeps its folders.
                let peer = trust.unheld(&entry.id).unwrap_or_else(|| (*entry).clone());
                !trust.owns(&own, &peer.id)
                    && peer.can_delegate
                    && peer
                        .shares
                        .iter()
                        .filter_map(|folder| shares.get(folder))
                        .any(|share| !exposed(share, repos).is_empty())
            })
            .map(|entry| entry.id)
            .collect()
    }

    /// The feed item that says [`Self::upgrade`] counted the peers named `names` as the
    /// owner's own, and how to take that back.
    fn counted(&self, names: &[String]) -> String {
        format!(
            "Counted as your own the peers that had a linked repository's folder before \
             Proofkin checked other people's peers' GitHub access: {}. They keep their folders \
             without a GitHub check. If one is another person's, take that back: proofkin \
             peers own NAME off{} (in the web UI: its Change…)",
            names.join(", "),
            self.profile_flag()
        )
    }

    /// ` --profile NAME` for a command about the profile it checks for, when it has one.
    fn profile_flag(&self) -> String {
        match &self.own {
            OwnSource::Profile { profile, .. } => format!(" --profile {}", profile.name),
            OwnSource::Fixed(_) => String::new(),
        }
    }
}

/// The GitHub account `peer` (named `name`) proved on `repo`'s host, to check its access
/// with. Err: why it has none there, and the account it proved on another host, if any.
fn proven_on(
    trust: &TrustStore,
    peer: &EndpointId,
    name: &str,
    repo: &Repo,
) -> Result<ProvenGithub, (String, Option<String>)> {
    let Some(account) = trust.proven_github(peer) else {
        let why = format!(
            "{name} has proven no GitHub account to read {} with",
            shown(repo)
        );
        return Err((why, None));
    };
    if !account.host.eq_ignore_ascii_case(&repo.host) {
        let why = format!(
            "{name}'s proven GitHub account {} is on {}, not on {}",
            account.login, account.host, repo.host
        );
        return Err((why, Some(account.login)));
    }
    Ok(account)
}

/// What `check` lets the peer (named `name`) have of `folder`, which holds `repo`: Err why
/// not, or a note when only read-only.
fn verdict(check: &Check, name: &str, folder: &str, repo: &Repo) -> Result<Option<String>, String> {
    match check.permission {
        RepoPermission::None => Err(format!(
            "{}, so it can't have folder {folder}",
            check.why(name, repo)
        )),
        RepoPermission::Read => Ok(Some(format!(
            "{name}'s GitHub account {} can only read {}, so it gets folder {folder} read-only, \
             without pull request steps",
            check.login.as_deref().unwrap_or_default(),
            shown(repo)
        ))),
        RepoPermission::Write => Ok(None),
    }
}

/// The linked repositories whose clones `share` holds: the one it is, and any whose clone
/// is in it or that it is in.
fn exposed<'a>(share: &Share, repos: &'a [Repo]) -> Vec<&'a Repo> {
    repos
        .iter()
        .filter(|r| {
            r.name == share.name
                || (!r.path.as_os_str().is_empty()
                    && (share.path.starts_with(&r.path) || r.path.starts_with(&share.path)))
        })
        .collect()
}

/// A repository as peers see it: `owner/repo`, or `host/owner/repo` off github.com.
fn shown(repo: &Repo) -> String {
    if repo
        .host
        .eq_ignore_ascii_case(crate::github::default_host())
    {
        repo.slug.clone()
    } else {
        format!("{}/{}", repo.host, repo.slug)
    }
}

/// The allowlist entry `peer` works as (see [`TrustStore::get`]): its own, or for an old key
/// a successor statement replaced, its successor's until the grace period ends.
fn entry(trust: &TrustStore, peer: &EndpointId) -> EndpointId {
    trust.get(peer).map_or(*peer, |p| p.id)
}

fn peer_name(trust: &TrustStore, peer: &EndpointId) -> String {
    trust
        .get(peer)
        .map_or_else(|| peer.fmt_short().to_string(), |p| p.name.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use iroh::SecretKey;

    use super::*;
    use crate::llm::Access;
    use crate::trust::TrustedPeer;

    /// A fake GitHub: what each account may do in each repository (nothing unless set), and
    /// how many times it was asked.
    #[derive(Default)]
    struct FakeGithub {
        permissions: Mutex<BTreeMap<(String, String), RepoPermission>>,
        asked: AtomicUsize,
    }

    impl FakeGithub {
        fn set(&self, login: &str, slug: &str, permission: RepoPermission) {
            self.permissions
                .lock()
                .unwrap()
                .insert((login.to_owned(), slug.to_owned()), permission);
        }

        fn asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl Permissions for FakeGithub {
        async fn permission(&self, _host: &str, slug: &str, login: &str) -> Result<RepoPermission> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            Ok(self
                .permissions
                .lock()
                .unwrap()
                .get(&(login.to_owned(), slug.to_owned()))
                .copied()
                .unwrap_or(RepoPermission::None))
        }
    }

    fn peer(name: &str, id: EndpointId, shares: &[&str]) -> TrustedPeer {
        TrustedPeer {
            name: name.into(),
            id,
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 10,
            access: Access::Full,
            shares: shares.iter().map(|s| (*s).to_owned()).collect(),
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    fn account(login: &str) -> ProvenGithub {
        ProvenGithub {
            login: login.into(),
            host: "github.com".into(),
        }
    }

    /// A GitHub account a peer proves (#1204): `login` on github.com, or `host/login`.
    fn proof(spec: &str) -> crate::trust::GithubAccount {
        crate::trust::GithubAccount::parse(spec).unwrap()
    }

    /// Alice's agent shares folder `app`, her clone of `acme/app`, and its data folder.
    /// Bob's peer `bob` (its key `bob_key`) proved GitHub account `bob-gh`.
    struct Alice {
        _dir: tempfile::TempDir,
        github: Arc<FakeGithub>,
        access: RepoAccess,
        trust: TrustStore,
        shares: ShareStore,
        repos: Vec<Repo>,
        bob: EndpointId,
        bob_key: SecretKey,
    }

    impl Alice {
        fn new(own: Own) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let app = dir.path().join("app");
            std::fs::create_dir(&app).unwrap();
            let mut shares = ShareStore::with_data(dir.path().join("data"));
            shares.add("app", &app, Access::Full).unwrap();
            let repos = vec![Repo {
                name: "app".into(),
                slug: "acme/app".into(),
                host: "github.com".into(),
                path: shares.get("app").unwrap().path.clone(),
                branch: "main".into(),
            }];
            let github = Arc::new(FakeGithub::default());
            let access = RepoAccess::new(dir.path().join("repo-access.json"), github.clone(), own);
            let bob_key = SecretKey::generate();
            let bob = bob_key.public();
            let mut trust = TrustStore::default();
            trust.allow(peer("bob", bob, &["data", "app"]));
            assert!(trust.prove(&bob, &proof("bob-gh"), 1));
            Self {
                _dir: dir,
                github,
                access,
                trust,
                shares,
                repos,
                bob,
                bob_key,
            }
        }

        fn app(&self) -> &Share {
            self.shares.get("app").unwrap()
        }

        async fn share(
            &self,
            trust: &TrustStore,
            peer: &EndpointId,
            name: &str,
        ) -> Result<Vec<String>, String> {
            let folders = ["data".to_owned(), "app".to_owned()];
            self.access
                .check_grant(trust, peer, name, &[], &folders, &self.shares, &self.repos)
                .await
        }

        fn standing(&self, trust: &TrustStore, peer: &EndpointId) -> Standing {
            let checks = self.access.checks();
            self.access
                .standing(&checks, trust, peer, self.app(), &self.repos)
        }

        /// Makes every recorded check `by` older.
        fn age_checks(&self, by: Duration) {
            Checks::update(&self.access.path, |checks| {
                for check in &mut checks.checks {
                    check.checked_ms -= by.as_millis() as u64;
                }
            })
            .unwrap();
        }
    }

    #[tokio::test]
    async fn sharing_a_linked_repository_with_a_peer_whose_account_can_read_it_succeeds() {
        let alice = Alice::new(Own::default());
        alice
            .github
            .set("bob-gh", "acme/app", RepoPermission::Write);
        let notes = alice.share(&alice.trust, &alice.bob, "bob").await.unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            alice.github.asked(),
            1,
            "only the folder that holds a linked repository is checked"
        );
        assert_eq!(alice.standing(&alice.trust, &alice.bob), Standing::Granted);
        alice
            .access
            .gate(&alice.trust, &alice.bob, alice.app(), &alice.repos, true)
            .await
            .unwrap();

        // Changing its other rights keeps a folder it had without asking GitHub again.
        let had = ["app".to_owned()];
        alice
            .access
            .check_grant(
                &alice.trust,
                &alice.bob,
                "bob",
                &had,
                &had,
                &alice.shares,
                &alice.repos,
            )
            .await
            .unwrap();
        assert_eq!(alice.github.asked(), 1);
    }

    #[tokio::test]
    async fn sharing_is_refused_without_access_or_a_proven_account_and_says_why() {
        let alice = Alice::new(Own::default());
        assert_eq!(
            alice
                .share(&alice.trust, &alice.bob, "bob")
                .await
                .unwrap_err(),
            "bob's GitHub account bob-gh can't read acme/app, so it can't have folder app"
        );
        assert_eq!(
            alice.standing(&alice.trust, &alice.bob),
            Standing::Suspended("bob's GitHub account bob-gh can't read acme/app".into())
        );

        let mut trust = alice.trust.clone();
        trust.proven.remove(&alice.bob.to_string());
        assert_eq!(
            alice.share(&trust, &alice.bob, "bob").await.unwrap_err(),
            "bob has proven no GitHub account to read acme/app with, so it can't have folder app"
        );
        assert!(trust.prove(&alice.bob, &proof("code.example.com/bob-gh"), 1));
        assert_eq!(
            alice.share(&trust, &alice.bob, "bob").await.unwrap_err(),
            "bob's proven GitHub account bob-gh is on code.example.com, not on github.com, so \
             it can't have folder app"
        );
        assert_eq!(
            alice.github.asked(),
            1,
            "GitHub is asked about proven accounts"
        );

        // Folders that hold no linked repository aren't checked.
        let data = ["data".to_owned()];
        let notes = alice
            .access
            .check_grant(
                &trust,
                &alice.bob,
                "bob",
                &[],
                &data,
                &alice.shares,
                &alice.repos,
            )
            .await
            .unwrap();
        assert!(notes.is_empty());
    }

    #[tokio::test]
    async fn the_owners_own_peers_are_not_checked() {
        let worker = SecretKey::generate().public();
        let alice = Alice::new(Own {
            account: Some(account("alice-gh")),
            peers: vec![worker],
        });
        let (desktop, laptop, desk) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let mut trust = alice.trust.clone();
        // An account the owner lists as theirs (`proofkin peers mine`), proved by desktop, and
        // the account the owner's profile signs in with, proved by laptop.
        trust.own_accounts = vec![crate::trust::GithubAccount::parse("alice-work").unwrap()];
        let peers = [
            ("worker", worker),
            ("desktop", desktop),
            ("laptop", laptop),
            ("desk", desk),
        ];
        for (name, id) in peers {
            trust.allow(peer(name, id, &["app"]));
            match name {
                // Marked as the owner's own (`proofkin peers own desk on`).
                "desk" => assert!(trust.set_own(&desk, true).is_some()),
                "desktop" => {
                    let work = crate::trust::GithubAccount::parse("Alice-Work").unwrap();
                    assert!(trust.prove(&desktop, &work, 1));
                }
                "laptop" => assert!(trust.prove(&laptop, &proof("Alice-GH"), 1)),
                _ => {}
            }
            assert_eq!(
                alice.share(&trust, &id, name).await.unwrap(),
                Vec::<String>::new()
            );
            assert_eq!(alice.standing(&trust, &id), Standing::Granted, "{name}");
            alice
                .access
                .gate(&trust, &id, alice.app(), &alice.repos, true)
                .await
                .unwrap();
        }
        trust.remove("bob");
        let upgraded = alice
            .access
            .upgrade(&trust, &alice.shares, &alice.repos)
            .await
            .unwrap();
        assert_eq!(
            upgraded,
            Upgraded::default(),
            "each is the owner's own already: none needs a mark"
        );
        assert_eq!(alice.github.asked(), 0, "GitHub wasn't asked about them");

        // One the owner marks as another person's machine (#1211) is checked like one,
        // whichever of the owner's accounts it proved.
        trust.set_other_person(laptop, true);
        assert_eq!(
            alice.share(&trust, &laptop, "laptop").await.unwrap_err(),
            "laptop's GitHub account Alice-GH can't read acme/app, so it can't have folder app"
        );
        assert_eq!(alice.github.asked(), 1);
        trust.set_other_person(desktop, true);
        assert!(!alice.access.owns(&trust, &desktop));
    }

    /// Whether `who` counts as the owner's own for each thing the one rule decides (#1325):
    /// Alice's linked repository's folder without a GitHub check, an MCP server whose offer
    /// names no peer, its Microsoft 365 grant without a confirmation, and approving its pull
    /// requests automatically without naming its person.
    async fn counted_own(alice: &Alice, trust: &TrustStore, who: &TrustedPeer) -> [bool; 4] {
        let own = alice.access.own();
        let folders = alice.share(trust, &who.id, &who.name).await.is_ok();
        let server = crate::mcp::McpServer::remote("https://t.example/mcp", false);
        let squads = crate::plan::SquadStore::default();
        let mcp = crate::shares::mcp_usable_by(&server, who, trust, &own, &squads);
        let owned = trust.owns_entry(&own, who, trust.is_other_person(&who.id));
        let m365 = who.m365_as_you(owned, None).is_none();
        let approvals = alice
            .shares
            .auto_for_other_people("acme/app", std::slice::from_ref(&who.name), trust, &own)
            .is_empty();
        [folders, mcp, m365, approvals]
    }

    /// Issue #1325: one rule says whether a peer is the owner's own, for linked repositories'
    /// folders, MCP servers, Microsoft 365 and automatic approvals alike. A peer that proved
    /// one of the owner's GitHub accounts is; once the one-time migration has run, a peer with
    /// only the owner's login typed for it isn't; a peer marked as another person's never is,
    /// whatever it proved.
    #[tokio::test]
    async fn one_rule_says_whether_a_peer_is_the_owners_own_for_folders_mcp_m365_and_approvals() {
        use crate::trust::{GithubAccount, M365Grant};
        let alice = Alice::new(Own {
            account: Some(account("alice")),
            peers: Vec::new(),
        });
        let entry = |name: &str, github: Option<&str>| TrustedPeer {
            github: github.map(str::to_owned),
            m365: Some(M365Grant::from_labels(["General"], false).unwrap()),
            ..peer(name, SecretKey::generate().public(), &["app"])
        };
        let (laptop, desk) = (entry("laptop", None), entry("desk", Some("alice")));
        // An allowlist saved before the migration, which runs once with the owner's login.
        let mut saved = serde_json::to_value(&alice.trust).unwrap();
        saved.as_object_mut().unwrap().remove("own_marks_migrated");
        let mut trust: TrustStore = serde_json::from_value(saved).unwrap();
        trust.remove("bob");
        assert!(trust.upgrade_own_marks(Some("alice")).is_empty());
        // Then laptop proves an account the owner lists as theirs (`proofkin peers mine`),
        // and the owner types their own login for desk.
        trust.own_accounts = vec![GithubAccount::parse("alice").unwrap()];
        trust.allow(laptop.clone());
        assert!(trust.prove(&laptop.id, &GithubAccount::parse("Alice").unwrap(), 1));
        trust.allow(desk.clone());

        assert_eq!(counted_own(&alice, &trust, &laptop).await, [true; 4]);
        assert_eq!(counted_own(&alice, &trust, &desk).await, [false; 4]);
        // Proving the account the owner's profile signs in with counts the same.
        assert!(trust.prove(&desk.id, &GithubAccount::parse("Alice").unwrap(), 1));
        assert_eq!(counted_own(&alice, &trust, &desk).await, [true; 4]);

        // Marked as another person's (#1211), neither is, whatever it proved.
        for who in [&laptop, &desk] {
            trust.set_other_person(who.id, true);
            assert_eq!(
                counted_own(&alice, &trust, who).await,
                [false; 4],
                "{}",
                who.name
            );
        }
    }

    #[tokio::test]
    async fn a_peer_that_lost_access_is_refused_before_work_once_the_check_is_an_hour_old() {
        let alice = Alice::new(Own::default());
        alice
            .github
            .set("bob-gh", "acme/app", RepoPermission::Write);
        alice.share(&alice.trust, &alice.bob, "bob").await.unwrap();
        alice.github.set("bob-gh", "acme/app", RepoPermission::None);
        let gate = |pull_request| {
            alice.access.gate(
                &alice.trust,
                &alice.bob,
                alice.app(),
                &alice.repos,
                pull_request,
            )
        };
        gate(false).await.unwrap();
        assert_eq!(
            alice.github.asked(),
            1,
            "the check is less than an hour old"
        );

        alice.age_checks(RECHECK_AFTER + Duration::from_secs(60));
        let refused = gate(false).await.unwrap_err();
        let hint = "If bob is yours, mark it as your own: proofkin peers own bob on (in the web \
                    UI: its Change…)";
        assert_eq!(
            refused.reason,
            format!("bob's GitHub account can no longer read acme/app. {hint}")
        );
        assert_eq!(
            refused.suspended,
            Some(format!(
                "Suspended folder app for bob: bob's GitHub account can no longer read acme/app. \
                 {hint}"
            ))
        );
        assert_eq!(alice.github.asked(), 2);
        assert_eq!(
            alice.standing(&alice.trust, &alice.bob),
            Standing::Suspended("bob's GitHub account can no longer read acme/app".into())
        );

        // It stays suspended: the next task is refused without a new feed item.
        let again = gate(true).await.unwrap_err();
        assert_eq!(again.reason, refused.reason);
        assert_eq!(again.suspended, None);
        assert_eq!(alice.github.asked(), 2);
    }

    #[tokio::test]
    async fn an_old_key_working_as_its_successor_is_checked_as_the_successor() {
        let alice = Alice::new(Own::default());
        alice
            .github
            .set("bob-gh", "acme/app", RepoPermission::Write);
        // Bob rotates its key (#1211): its entry and the account it proved go to the new key,
        // and the old key works as the new one until the grace period ends.
        let new = SecretKey::generate().public();
        let now = crate::runs::unix_now();
        let statement =
            crate::keys::KeySuccessor::sign(&alice.bob_key, new, now, crate::keys::DEFAULT_GRACE)
                .unwrap();
        let mut trust = alice.trust.clone();
        trust.apply_successors(&[statement], now).unwrap();
        alice
            .access
            .gate(&trust, &alice.bob, alice.app(), &alice.repos, true)
            .await
            .unwrap();
        assert_eq!(alice.standing(&trust, &alice.bob), Standing::Granted);
        assert_eq!(alice.standing(&trust, &new), Standing::Granted);
        assert_eq!(alice.github.asked(), 1, "checked once, as the new key");
    }

    #[tokio::test]
    async fn an_account_that_can_only_read_gets_read_only_access_and_no_pull_request_steps() {
        let alice = Alice::new(Own::default());
        alice.github.set("bob-gh", "acme/app", RepoPermission::Read);
        assert_eq!(
            alice.share(&alice.trust, &alice.bob, "bob").await.unwrap(),
            [
                "bob's GitHub account bob-gh can only read acme/app, so it gets folder app \
                 read-only, without pull request steps"
            ]
        );
        assert_eq!(alice.standing(&alice.trust, &alice.bob), Standing::ReadOnly);
        let gate = |pull_request| {
            alice.access.gate(
                &alice.trust,
                &alice.bob,
                alice.app(),
                &alice.repos,
                pull_request,
            )
        };
        gate(false).await.unwrap();
        assert_eq!(
            gate(true).await.unwrap_err().reason,
            "bob's GitHub account can only read acme/app, so it gets no pull request steps \
             there. If bob is yours, mark it as your own: proofkin peers own bob on (in the web \
             UI: its Change…)"
        );
    }

    #[tokio::test]
    async fn existing_shares_failing_the_check_after_the_upgrade_are_suspended_with_a_feed_item() {
        let worker = SecretKey::generate().public();
        let alice = Alice::new(Own {
            account: None,
            peers: vec![worker],
        });
        let (carol, dave) = (
            SecretKey::generate().public(),
            SecretKey::generate().public(),
        );
        let mut trust = alice.trust.clone();
        trust.allow(peer("carol", carol, &["data", "app"]));
        assert!(trust.prove(&carol, &proof("carol-gh"), 1));
        trust.allow(peer("dave", dave, &["app"]));
        trust.allow(peer("worker", worker, &["app"]));
        // Only peers the owner marked as other people's are checked (#1308).
        for id in [alice.bob, carol, dave] {
            trust.set_other_person(id, true);
        }
        alice
            .github
            .set("carol-gh", "acme/app", RepoPermission::Write);

        let upgraded = alice
            .access
            .upgrade(&trust, &alice.shares, &alice.repos)
            .await
            .unwrap();
        assert!(upgraded.own.is_empty(), "{upgraded:?}");
        assert_eq!(
            upgraded.suspended,
            [
                "Suspended folder app for bob: bob's GitHub account bob-gh can't read acme/app. \
                 If bob is yours, mark it as your own: proofkin peers own bob on (in the web UI: \
                 its Change…)",
                "Suspended folder app for dave: dave has proven no GitHub account to read \
                 acme/app with. If dave is yours, mark it as your own: proofkin peers own dave on \
                 (in the web UI: its Change…)",
            ]
        );
        assert_eq!(
            alice.standing(&trust, &alice.bob),
            Standing::Suspended("bob's GitHub account bob-gh can't read acme/app".into())
        );
        assert_eq!(alice.standing(&trust, &carol), Standing::Granted);
        assert_eq!(alice.standing(&trust, &worker), Standing::Granted);
        assert_eq!(alice.github.asked(), 2);

        // Once is enough.
        let again = alice
            .access
            .upgrade(&trust, &alice.shares, &alice.repos)
            .await
            .unwrap();
        assert_eq!(again, Upgraded::default());
        assert_eq!(alice.github.asked(), 2);
    }

    /// A worker v0.55.1 checked once already (#1308): its saved allowlist gives its boss
    /// folder app with no mark either way, and that check suspended the folder because the
    /// boss proved no GitHub account. On this release, the worker counts the boss as the
    /// owner's own, once, and saves the mark, so the boss's task and pull request step pass
    /// again without asking GitHub. A peer marked as another person's is still refused, told
    /// how to mark it as the owner's own with the profile's command; marked so, as `proofkin
    /// peers own` saves it, it gets the folder back, and unmarked it is refused again.
    #[tokio::test]
    async fn a_boss_suspended_by_v0_55_1_is_counted_as_the_owners_own_once_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(dir.path(), "worker").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        let app = dir.path().join("app");
        std::fs::create_dir(&app).unwrap();
        let mut shares = ShareStore::with_data(dir.path().join("data"));
        shares.add("app", &app, Access::Full).unwrap();
        let share = shares.get("app").unwrap().clone();
        let repos = vec![Repo {
            name: "app".into(),
            slug: "acme/app".into(),
            host: "github.com".into(),
            path: share.path.clone(),
            branch: "main".into(),
        }];
        let [boss, carol, dave] = [(); 3].map(|_| SecretKey::generate().public());
        let (_, saved) = profile
            .update_trust(|trust| {
                trust.allow(peer("boss", boss, &["data", "app"]));
                trust.allow(peer("carol", carol, &["app"]));
                trust.set_other_person(carol, true);
                trust.allow(peer("dave", dave, &["data"]));
                Ok(())
            })
            .unwrap();
        // As v0.55.1 saved its one-time check, without the field this release adds.
        let why = "boss has proven no GitHub account to read acme/app with";
        let v0_55_1 = serde_json::json!({
            "upgraded": true,
            "checks": [{
                "peer": boss,
                "host": "github.com",
                "repo": "acme/app",
                "permission": "none",
                "why": why,
                "checked_ms": crate::check_history::now_ms(),
            }],
        });
        std::fs::write(profile.repo_access_path(), v0_55_1.to_string()).unwrap();
        let access = RepoAccess::for_profile(&profile);
        let standing = |trust: &TrustStore, id: EndpointId| {
            access.standing(&access.checks(), trust, &id, &share, &repos)
        };
        assert_eq!(standing(&saved, boss), Standing::Suspended(why.into()));

        let upgraded = access.upgrade(&saved, &shares, &repos).await.unwrap();
        assert_eq!(upgraded.own, [boss]);
        assert!(upgraded.suspended.is_empty(), "{upgraded:?}");
        assert_eq!(
            upgraded.counted.as_deref(),
            Some(
                "Counted as your own the peers that had a linked repository's folder before \
                 Proofkin checked other people's peers' GitHub access: boss. They keep their \
                 folders without a GitHub check. If one is another person's, take that back: \
                 proofkin peers own NAME off --profile worker (in the web UI: its Change…)"
            )
        );
        let marked = profile.trust().unwrap();
        assert!(marked.get(&boss).unwrap().own);
        assert!(!marked.get(&carol).unwrap().own);
        assert!(
            !marked.get(&dave).unwrap().own,
            "it had no linked repository"
        );
        // A running agent's allowlist, as it was before, follows the saved mark.
        let live = access.trust_now(&saved);
        assert_eq!(standing(&live, boss), Standing::Granted);
        for pull_request in [false, true] {
            access
                .gate(&live, &boss, &share, &repos, pull_request)
                .await
                .unwrap();
        }

        let refused = access
            .gate(&live, &carol, &share, &repos, false)
            .await
            .unwrap_err();
        let hint = "If carol is yours, mark it as your own: proofkin peers own carol on --profile \
                    worker (in the web UI: its Change…)";
        let no_account = "carol has proven no GitHub account to read acme/app with";
        assert_eq!(refused.reason, format!("{no_account}. {hint}"));
        assert_eq!(
            refused.suspended,
            Some(format!(
                "Suspended folder app for carol: {no_account}. {hint}"
            ))
        );

        // Marked as the owner's own, carol isn't another person's any more and gets the folder
        // back; unmarked, she is refused again.
        for own in [true, false] {
            let (name, _) = profile
                .update_trust(|trust| Ok(trust.set_own(&carol, own)))
                .unwrap();
            assert_eq!(name.as_deref(), Some("carol"));
            let live = access.trust_now(&saved);
            assert!(!live.is_other_person(&carol));
            let gate = access.gate(&live, &carol, &share, &repos, true).await;
            assert_eq!(gate.is_ok(), own, "{gate:?}");
            assert_eq!(standing(&live, carol) == Standing::Granted, own);
        }

        // Once is enough: the owner took the boss's mark back, and it stays so.
        profile
            .update_trust(|trust| Ok(trust.set_own(&boss, false)))
            .unwrap();
        let again = access
            .upgrade(&profile.trust().unwrap(), &shares, &repos)
            .await
            .unwrap();
        assert_eq!(again, Upgraded::default());
        assert!(!profile.trust().unwrap().get(&boss).unwrap().own);
    }
}
