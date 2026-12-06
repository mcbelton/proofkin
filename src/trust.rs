//! Who an agent will talk to. Every peer is identified by its public key
//! (iroh `EndpointId`, authenticated by the QUIC/TLS handshake); connections from
//! keys that are not on the profile's allowlist are dropped, and only peers marked
//! `can_delegate` may hand this agent LLM tasks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write;
use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use iroh::{EndpointAddr, EndpointId, TransportAddr};
use serde::{Deserialize, Serialize};

use crate::llm::Access;
use crate::protocol::ControlScope;
use crate::workiq::content::Audience;

pub const DEFAULT_TASKS_PER_HOUR: u32 = 20;

fn default_tasks_per_hour() -> u32 {
    DEFAULT_TASKS_PER_HOUR
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    /// Local alias for the peer (used in `/delegate <provider>@<name>`).
    pub name: String,
    pub id: EndpointId,
    /// Last known addresses (relay URLs / IPs). Optional on the internet, where
    /// the id alone is resolved through address lookup.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub addrs: BTreeSet<TransportAddr>,
    /// Whether this peer may delegate LLM tasks to us (spending our accounts).
    #[serde(default)]
    pub can_delegate: bool,
    /// Whether this authenticated peer may ask us to install a newer Proofkin release.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_upgrade: bool,
    /// Let this peer set our availability. The grant is one way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_control: bool,
    /// Do not send new work to this peer. The peer is not told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    #[serde(default = "default_tasks_per_hour")]
    pub tasks_per_hour: u32,
    /// Most a delegated task from this peer may do; capped by each shared folder's maximum.
    #[serde(default)]
    pub access: Access,
    /// Names of the folders shared with this peer (see [`crate::shares`]).
    #[serde(default = "default_shares")]
    pub shares: Vec<String>,
    /// What this peer may have of this agent's Microsoft 365 data. Absent: nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m365: Option<M365Grant>,
    /// The peer's GitHub account, as this agent's owner knows it. It isn't checked: pull request
    /// steps ask the account the peer proved (see [`TrustStore::review_login`]), and a typed account
    /// that disagrees is flagged. A peer on an account different from the owner's, or on none
    /// known, is another person's: a plan this agent's model makes for it waits for the owner (see
    /// [`crate::plan::Recipients::others_peers`]). Absent: not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
    /// The factory agents this peer may see in its catalog and import, as their owner
    /// publishes them (see [`crate::factory::catalog`]). Empty: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

/// A peer's grant to Microsoft 365 (Work IQ) content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct M365Grant {
    /// Sensitivity label names the peer may receive; `unlabeled` allows content
    /// without a label.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Its tasks may use this agent's Work IQ gateway (read only).
    #[serde(default)]
    pub tools: bool,
}

impl M365Grant {
    /// A grant of the sensitivity labels named in `names` (`unlabeled` allows content without
    /// a label) and, with `tools`, of this agent's Work IQ. It takes label names only: at
    /// least one, never `unknown` or `off`, each kept once whatever its case (blank names are
    /// left out). What it refuses, [`M365GrantError`] says without the CLI's flags.
    pub fn from_labels(
        names: impl IntoIterator<Item = impl AsRef<str>>,
        tools: bool,
    ) -> Result<Self, M365GrantError> {
        let mut labels: Vec<String> = Vec::new();
        for name in names {
            let name = name.as_ref().trim();
            if name.eq_ignore_ascii_case(crate::workiq::content::UNKNOWN) {
                return Err(M365GrantError::Unknown(name.to_owned()));
            }
            if name.eq_ignore_ascii_case("off") {
                return Err(M365GrantError::Off(name.to_owned()));
            }
            if !name.is_empty() && !labels.iter().any(|l| l.eq_ignore_ascii_case(name)) {
                labels.push(name.to_owned());
            }
        }
        if labels.is_empty() {
            return Err(M365GrantError::NoLabels);
        }
        Ok(Self { labels, tools })
    }

    /// Reads `--m365`: comma-separated label names, as [`Self::from_labels`] takes them, or
    /// `off` on its own for no grant. What it refuses names the CLI's flags.
    pub fn parse(spec: &str, tools: bool) -> Result<Option<Self>> {
        if spec.trim().eq_ignore_ascii_case("off") {
            if tools {
                bail!("--m365-tools can't be combined with --m365 off");
            }
            return Ok(None);
        }
        match Self::from_labels(spec.split(','), tools) {
            Ok(grant) => Ok(Some(grant)),
            Err(M365GrantError::Unknown(label)) => bail!(
                "--m365 can't include '{label}': it stands for Work IQ content with no label \
                 information, whose sensitivity isn't known, so no peer gets it"
            ),
            Err(M365GrantError::Off(label)) => bail!(
                "--m365 can't include '{label}' among label names: --m365 off on its own removes \
                 the grant"
            ),
            Err(M365GrantError::NoLabels) => {
                bail!("--m365 needs label names (General,Public,unlabeled) or off")
            }
        }
    }

    /// A short description for listings.
    pub fn describe(&self) -> String {
        format!(
            "labels: {}{}",
            self.labels.join(","),
            if self.tools { ", tools" } else { "" }
        )
    }
}

/// Why [`M365Grant::from_labels`] refuses a grant; it says so without the CLI's flags, as the
/// web UI shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum M365GrantError {
    /// A label is `unknown` (as given): content with no label information, which no peer gets.
    Unknown(String),
    /// A label is `off` (as given), which isn't a label name.
    Off(String),
    /// There is no label name.
    NoLabels,
}

impl fmt::Display for M365GrantError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(label) => write!(
                f,
                "The labels can't include '{label}': it stands for content with no label \
                 information, whose sensitivity isn't known, so no peer gets it"
            ),
            Self::Off(label) => write!(
                f,
                "The labels can't include '{label}': it isn't a label name; to give no \
                 Microsoft 365 content, remove the grant"
            ),
            Self::NoLabels => {
                f.write_str("Give at least one label name, e.g. General, Public, unlabeled")
            }
        }
    }
}

impl std::error::Error for M365GrantError {}

fn default_shares() -> Vec<String> {
    vec![crate::shares::DATA_SHARE.to_owned()]
}

impl TrustedPeer {
    pub fn addr(&self) -> EndpointAddr {
        EndpointAddr::from_parts(self.id, self.addrs.iter().cloned())
    }
}

/// A GitHub account: the host its owner signs in at (`github.com`, a GHE.com or an Enterprise
/// Server host) and its login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAccount {
    pub host: String,
    pub login: String,
}

impl GithubAccount {
    /// The account `login` at `host`, if they can be a GitHub host and login. The host is kept
    /// in lower case.
    pub fn new(host: &str, login: &str) -> Result<Self, String> {
        let host = host.trim().to_ascii_lowercase();
        let login = login.trim();
        if !host_ok(&host) {
            return Err(format!("'{host}' isn't a GitHub host name"));
        }
        if !crate::github::login_ok(login) {
            return Err(format!("'{login}' isn't a GitHub login"));
        }
        Ok(Self {
            host,
            login: login.to_owned(),
        })
    }

    /// Reads `login` (an account on github.com) or `host/login`.
    pub fn parse(spec: &str) -> Result<Self, String> {
        match spec.trim().rsplit_once('/') {
            Some((host, login)) => Self::new(host, login),
            None => Self::new(crate::profile::DEFAULT_GITHUB_HOST, spec),
        }
    }

    /// Whether this is `login` at `host`; GitHub ignores the case of both.
    pub fn is(&self, host: &str, login: &str) -> bool {
        self.host.eq_ignore_ascii_case(host) && self.login.eq_ignore_ascii_case(login)
    }
}

impl fmt::Display for GithubAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.host, self.login)
    }
}

/// Whether `host` is a plain host name: dot-separated labels of lower-case letters, digits and
/// hyphens, with no scheme, user, port or path.
pub fn host_ok(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The GitHub account a peer proved to this agent (see [`crate::account_proof`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenAccount {
    pub host: String,
    pub login: String,
    /// When it last proved it (unix milliseconds).
    pub proven_ms: u64,
}

impl ProvenAccount {
    pub fn account(&self) -> GithubAccount {
        GithubAccount {
            host: self.host.clone(),
            login: self.login.clone(),
        }
    }
}

/// A peer paused until it proves its GitHub account again: why, since when, and the grants
/// its entry gets back then.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountHold {
    pub reason: String,
    pub since_ms: u64,
    #[serde(default)]
    pub kept: KeptGrants,
    /// While [`TrustStore::update`] changes the allowlist, the entry has its grants back, so a
    /// change sees and edits them; they are kept again before it is saved.
    #[serde(skip)]
    open: bool,
}

/// The grants a held peer's entry gets back when it proves its account again.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptGrants {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_delegate: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_upgrade: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_control: bool,
    /// Its owner had paused it as well: it stays paused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shares: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub m365: Option<M365Grant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

impl KeptGrants {
    fn of(peer: &TrustedPeer) -> Self {
        Self {
            can_delegate: peer.can_delegate,
            can_upgrade: peer.can_upgrade,
            can_control: peer.can_control,
            paused: peer.paused,
            shares: peer.shares.clone(),
            m365: peer.m365.clone(),
            agents: peer.agents.clone(),
        }
    }

    fn restore(self, peer: &mut TrustedPeer) {
        peer.can_delegate = self.can_delegate;
        peer.can_upgrade = self.can_upgrade;
        peer.can_control = self.can_control;
        peer.paused = self.paused;
        peer.shares = self.shares;
        peer.m365 = self.m365;
        peer.agents = self.agents;
    }
}

/// Takes every grant from a held peer's entry and pauses it.
fn strip(peer: &mut TrustedPeer) {
    KeptGrants {
        paused: true,
        ..KeptGrants::default()
    }
    .restore(peer);
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default)]
    pub peers: Vec<TrustedPeer>,
    /// Keys this profile refuses without a notice.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub ignored: BTreeSet<EndpointId>,
    /// What a peer's control grant covers, by its endpoint ID, when not everything
    /// (`proofkin peers control boss on --availability`). A grant without an entry covers
    /// availability and limits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub control_scopes: BTreeMap<String, ControlScope>,
    /// The GitHub accounts peers proved to this agent, by endpoint ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub proven: BTreeMap<String, ProvenAccount>,
    /// Peers paused until they prove their GitHub account again, by endpoint ID. Their
    /// entries keep no grants meanwhile (see [`TrustStore::hold`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub held: BTreeMap<String, AccountHold>,
    /// The owner's own GitHub accounts (`proofkin peers mine`): a peer that proved one of them
    /// is the owner's own machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own_accounts: Vec<GithubAccount>,
}

impl TrustStore {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        writeln!(bytes)?;
        crate::store::write_atomic(path, &bytes)
    }

    /// Loads, changes and saves the allowlist under its lock, so the CLI and web UI
    /// do not overwrite each other's changes. Returns the result and the saved list.
    /// While `change` runs, held peers' entries have their grants back, so it edits the
    /// grants they get when they prove their account again.
    pub fn update<T>(
        path: &Path,
        change: impl FnOnce(&mut TrustStore) -> Result<T>,
    ) -> Result<(T, TrustStore)> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut trust = Self::load(path)?;
        trust.open_holds();
        let out = change(&mut trust)?;
        trust.close_holds();
        trust.save(path)?;
        Ok((out, trust))
    }

    fn open_holds(&mut self) {
        for (id, hold) in &mut self.held {
            if let Some(peer) = self.peers.iter_mut().find(|p| p.id.to_string() == *id) {
                hold.kept.clone().restore(peer);
                hold.open = true;
            }
        }
    }

    fn close_holds(&mut self) {
        self.prune();
        for (id, hold) in &mut self.held {
            if !hold.open {
                continue;
            }
            if let Some(peer) = self.peers.iter_mut().find(|p| p.id.to_string() == *id) {
                hold.kept = KeptGrants::of(peer);
                strip(peer);
            }
            hold.open = false;
        }
    }

    /// Forgets the proofs and holds of peers no longer on the allowlist.
    fn prune(&mut self) {
        let ids: BTreeSet<String> = self.peers.iter().map(|p| p.id.to_string()).collect();
        self.proven.retain(|id, _| ids.contains(id));
        self.held.retain(|id, _| ids.contains(id));
    }

    pub fn get(&self, id: &EndpointId) -> Option<&TrustedPeer> {
        self.peers.iter().find(|p| &p.id == id)
    }

    /// What `id`'s control grant covers, if it may control this agent at all.
    pub fn control_scope(&self, id: &EndpointId) -> ControlScope {
        self.control_scopes
            .get(&id.to_string())
            .copied()
            .unwrap_or_default()
    }

    /// Makes `id`'s control grant cover `scope`.
    pub fn set_control_scope(&mut self, id: &EndpointId, scope: ControlScope) {
        if scope.is_all() {
            self.control_scopes.remove(&id.to_string());
        } else {
            self.control_scopes.insert(id.to_string(), scope);
        }
    }

    pub fn get_by_name(&self, name: &str) -> Option<&TrustedPeer> {
        self.peers.iter().find(|p| p.name == name)
    }

    /// The grant of the entry that `allow` would replace (same id or name), so re-allowing a
    /// peer without mentioning Microsoft 365 keeps it.
    pub fn m365_of(&self, id: &EndpointId, name: &str) -> Option<M365Grant> {
        self.replaced(id, name).and_then(|p| p.m365.clone())
    }

    /// The GitHub account of the entry that `allow` would replace, so re-allowing a peer
    /// without naming one keeps it.
    pub fn github_of(&self, id: &EndpointId, name: &str) -> Option<String> {
        self.replaced(id, name).and_then(|p| p.github.clone())
    }

    /// The factory agents granted to the peer that `allow` would replace (see
    /// [`TrustedPeer::agents`]), so changing a peer's other rights keeps them.
    pub fn agents_of(&self, id: &EndpointId, name: &str) -> Vec<String> {
        self.replaced(id, name)
            .map(|p| p.agents.clone())
            .unwrap_or_default()
    }

    /// The entry `allow` would replace: the one with id `id`, else the one named `name`.
    fn replaced(&self, id: &EndpointId, name: &str) -> Option<&TrustedPeer> {
        self.peers
            .iter()
            .find(|p| &p.id == id)
            .or_else(|| self.get_by_name(name))
    }

    /// Who work context may go to when it is sent to `id`: `Local` for the owner's own
    /// digital workers (`workers`, their endpoint ids), the grant's labels for a granted
    /// peer, and `None` (refuse) for everyone else.
    pub fn audience_for(&self, id: &EndpointId, workers: &[EndpointId]) -> Option<Audience> {
        if workers.contains(id) {
            return Some(Audience::Local);
        }
        let grant = self.get(id)?.m365.as_ref()?;
        Some(Audience::peer(grant.labels.iter().cloned()))
    }

    /// Adds or updates a peer; an existing entry with the same id or name is replaced. A held
    /// peer's new grants are kept until it proves its account again.
    pub fn allow(&mut self, mut peer: TrustedPeer) {
        match self.held.get_mut(&peer.id.to_string()) {
            Some(hold) if !hold.open => {
                peer.paused |= hold.kept.paused;
                hold.kept = KeptGrants::of(&peer);
                strip(&mut peer);
            }
            // Updating grants does not resume a peer.
            _ => peer.paused |= self.get(&peer.id).is_some_and(|p| p.paused),
        }
        self.ignored.remove(&peer.id);
        self.peers
            .retain(|p| p.id != peer.id && p.name != peer.name);
        self.peers.push(peer);
        self.peers.sort_by(|a, b| a.name.cmp(&b.name));
        self.prune();
    }

    /// Refuses a key without notices, taking back any allowlist entry for that key.
    pub fn ignore(&mut self, id: EndpointId) {
        self.peers.retain(|p| p.id != id);
        self.control_scopes.remove(&id.to_string());
        self.ignored.insert(id);
        self.prune();
    }

    /// Removes the peer with this name or id; returns whether one was removed.
    pub fn remove(&mut self, name_or_id: &str) -> bool {
        let id = EndpointId::from_str(name_or_id).ok();
        let before = self.peers.len();
        let mut removed = Vec::new();
        self.peers.retain(|p| {
            let keep = p.name != name_or_id && Some(p.id) != id;
            if !keep {
                removed.push(p.id.to_string());
            }
            keep
        });
        for id in removed {
            self.control_scopes.remove(&id);
        }
        self.prune();
        self.peers.len() != before
    }

    /// Records that `id` proved `account` at `now_ms`. Returns whether that is news: its first
    /// proof, or another account than before. A key not on the allowlist proves nothing.
    pub fn prove(&mut self, id: &EndpointId, account: &GithubAccount, now_ms: u64) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        let proven = ProvenAccount {
            host: account.host.clone(),
            login: account.login.clone(),
            proven_ms: now_ms,
        };
        let before = self.proven.insert(id.to_string(), proven);
        before.is_none_or(|p| !account.is(&p.host, &p.login))
    }

    /// The GitHub account `id` proved to this agent, if any.
    pub fn proven_account(&self, id: &EndpointId) -> Option<&ProvenAccount> {
        self.proven.get(&id.to_string())
    }

    /// Why `id` is paused until it proves its account again, if it is.
    pub fn hold_of(&self, id: &EndpointId) -> Option<&AccountHold> {
        self.held.get(&id.to_string())
    }

    pub fn is_held(&self, id: &EndpointId) -> bool {
        self.held.contains_key(&id.to_string())
    }

    /// Pauses `id` until it proves its GitHub account again, for `reason`: its entry has no
    /// grants meanwhile, and gets them back from [`TrustStore::release`]. Returns whether it
    /// wasn't held already; a held peer gets the new reason.
    pub fn hold(&mut self, id: &EndpointId, reason: &str, now_ms: u64) -> bool {
        let key = id.to_string();
        if let Some(hold) = self.held.get_mut(&key) {
            hold.reason = reason.to_owned();
            return false;
        }
        let Some(peer) = self.peers.iter_mut().find(|p| &p.id == id) else {
            return false;
        };
        let kept = KeptGrants::of(peer);
        strip(peer);
        let hold = AccountHold {
            reason: reason.to_owned(),
            since_ms: now_ms,
            kept,
            open: false,
        };
        self.held.insert(key, hold);
        true
    }

    /// Ends `id`'s hold: its entry gets its grants back. Returns whether it was held.
    pub fn release(&mut self, id: &EndpointId) -> bool {
        let Some(hold) = self.held.remove(&id.to_string()) else {
            return false;
        };
        if !hold.open
            && let Some(peer) = self.peers.iter_mut().find(|p| &p.id == id)
        {
            hold.kept.restore(peer);
        }
        true
    }

    /// `id`'s entry with the grants its owner gave it, also while it is held.
    pub fn unheld(&self, id: &EndpointId) -> Option<TrustedPeer> {
        let mut peer = self.get(id)?.clone();
        if let Some(hold) = self.hold_of(id)
            && !hold.open
        {
            hold.kept.clone().restore(&mut peer);
        }
        Some(peer)
    }

    /// Takes `id`'s entry, proof and hold, and the owner's accounts, as `saved` has them: a
    /// running agent follows what it saved.
    pub fn adopt(&mut self, saved: &TrustStore, id: &EndpointId) {
        let key = id.to_string();
        self.peers.retain(|p| &p.id != id);
        if let Some(peer) = saved.get(id) {
            self.peers.retain(|p| p.name != peer.name);
            self.peers.push(peer.clone());
            self.peers.sort_by(|a, b| a.name.cmp(&b.name));
        }
        match saved.proven.get(&key) {
            Some(proven) => self.proven.insert(key.clone(), proven.clone()),
            None => self.proven.remove(&key),
        };
        match saved.held.get(&key) {
            Some(hold) => self.held.insert(key, hold.clone()),
            None => self.held.remove(&key),
        };
        self.own_accounts.clone_from(&saved.own_accounts);
    }

    /// The GitHub login pull request steps ask `id` to review with: the account it proved,
    /// at `host` when given. None while it is held or hasn't proven one; the typed
    /// [`TrustedPeer::github`] is never used.
    pub fn review_login(&self, id: &EndpointId, host: Option<&str>) -> Option<&str> {
        if self.is_held(id) {
            return None;
        }
        let proven = self.proven_account(id)?;
        if host.is_some_and(|host| !host.eq_ignore_ascii_case(&proven.host)) {
            return None;
        }
        Some(&proven.login)
    }

    /// Whether `id` reviews or approves pull requests at `host` for this agent as `login`, the
    /// GitHub account it says it posts them with: only once it proved that account there, and
    /// not while it is held.
    pub fn reviews_as(&self, id: &EndpointId, host: &str, login: &str) -> bool {
        self.review_login(id, Some(host))
            .is_some_and(|proven| proven.eq_ignore_ascii_case(login))
    }

    /// Whether the GitHub account the owner typed for `id` isn't the one it proved: it is
    /// flagged, and not used.
    pub fn typed_disagrees(&self, id: &EndpointId) -> bool {
        let (Some(peer), Some(proven)) = (self.get(id), self.proven_account(id)) else {
            return false;
        };
        peer.github
            .as_deref()
            .map(str::trim)
            .is_some_and(|typed| match typed.rsplit_once('/') {
                Some((host, login)) => !proven.account().is(host, login),
                None => !typed.eq_ignore_ascii_case(&proven.login),
            })
    }

    /// Whether `id` proved one of the owner's own accounts ([`TrustStore::own_accounts`]),
    /// so it is the owner's own machine. A held peer isn't, until it proves its account again.
    pub fn is_owners_own(&self, id: &EndpointId) -> bool {
        !self.is_held(id)
            && self.proven_account(id).is_some_and(|proven| {
                self.own_accounts
                    .iter()
                    .any(|own| own.is(&proven.host, &proven.login))
            })
    }
}

const TICKET_PREFIX: &str = "p2pa1";

/// What one agent gives another so it can be allowlisted and dialed: its public
/// key, its addresses and its suggested name. Encoded as `p2pa1<base64url json>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket {
    pub name: String,
    pub addr: EndpointAddr,
}

impl Ticket {
    pub fn encode(&self) -> String {
        let json = serde_json::to_vec(self).expect("ticket serializes");
        format!(
            "{TICKET_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&json)
        )
    }

    /// Parses a ticket, or a bare hex/base32 endpoint id (no addresses, no name).
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if let Some(body) = s.strip_prefix(TICKET_PREFIX) {
            let json = data_encoding::BASE64URL_NOPAD
                .decode(body.as_bytes())
                .map_err(|e| anyhow!("invalid ticket: {e}"))?;
            return serde_json::from_slice(&json).context("invalid ticket");
        }
        match EndpointId::from_str(s) {
            Ok(id) => Ok(Self {
                name: String::new(),
                addr: EndpointAddr::new(id),
            }),
            Err(_) => bail!("not a proofkin ticket or endpoint id: {s}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn peer(name: &str) -> TrustedPeer {
        TrustedPeer {
            name: name.into(),
            id: SecretKey::generate().public(),
            addrs: BTreeSet::new(),
            can_delegate: false,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: DEFAULT_TASKS_PER_HOUR,
            access: Access::ReadOnly,
            shares: default_shares(),
            m365: None,
            github: None,
            agents: Vec::new(),
        }
    }

    #[test]
    fn nothing_is_allowed_by_default_and_absent_grants_stay_out_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let bob = peer("bob");
        let mut store = TrustStore::default();
        store.allow(bob.clone());
        store.save(&path).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("m365"));
        let loaded = TrustStore::load(&path).unwrap();
        assert_eq!(loaded.get(&bob.id).unwrap().m365, None);
        assert_eq!(loaded.audience_for(&bob.id, &[]), None);
    }

    #[test]
    fn m365_labels_are_stored_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let grant = M365Grant::parse("General, Public,unlabeled,general", true)
            .unwrap()
            .unwrap();
        assert_eq!(grant.labels, ["General", "Public", "unlabeled"]);
        assert!(grant.tools);
        let mut store = TrustStore::default();
        let bob = TrustedPeer {
            m365: Some(grant.clone()),
            github: None,
            agents: Vec::new(),
            ..peer("bob")
        };
        store.allow(bob.clone());
        store.save(&path).unwrap();
        let loaded = TrustStore::load(&path).unwrap();
        assert_eq!(loaded.get(&bob.id).unwrap().m365, Some(grant));
    }

    #[test]
    fn m365_off_removes_the_grant_and_bad_specs_are_refused() {
        assert_eq!(M365Grant::parse("off", false).unwrap(), None);
        assert_eq!(M365Grant::parse(" OFF ", false).unwrap(), None);
        // What `--m365` refuses names the CLI's flags.
        let refused =
            |spec: &str, tools: bool| M365Grant::parse(spec, tools).unwrap_err().to_string();
        assert_eq!(
            refused("off", true),
            "--m365-tools can't be combined with --m365 off"
        );
        assert_eq!(
            refused(" , ", false),
            "--m365 needs label names (General,Public,unlabeled) or off"
        );
        // Content without label information can't be granted to anyone.
        let error = refused("General, Unknown", false);
        assert!(
            error.starts_with("--m365 can't include 'Unknown': ")
                && error.contains("no label information"),
            "{error}"
        );
        // `off` isn't a label name: it only stands alone.
        assert_eq!(
            refused("General, off", false),
            "--m365 can't include 'off' among label names: --m365 off on its own removes the \
             grant"
        );
    }

    #[test]
    fn allowing_again_keeps_the_grant_unless_replaced() {
        let grant = M365Grant::parse("Public", false).unwrap();
        let bob = TrustedPeer {
            m365: grant.clone(),
            github: None,
            agents: Vec::new(),
            ..peer("bob")
        };
        let mut store = TrustStore::default();
        store.allow(bob.clone());
        assert_eq!(store.m365_of(&bob.id, "bob"), grant);
        assert_eq!(store.m365_of(&bob.id, "other"), grant);
        assert_eq!(store.m365_of(&peer("x").id, "bob"), grant);
        assert_eq!(store.m365_of(&peer("x").id, "x"), None);
        let again = TrustedPeer {
            can_delegate: true,
            m365: store.m365_of(&bob.id, "bob"),
            ..bob.clone()
        };
        store.allow(again);
        assert_eq!(store.get(&bob.id).unwrap().m365, grant);
        store.allow(TrustedPeer {
            m365: None,
            github: None,
            agents: Vec::new(),
            ..bob.clone()
        });
        assert_eq!(store.get(&bob.id).unwrap().m365, None);
    }

    #[test]
    fn the_audience_is_local_for_digital_workers_and_the_grant_for_peers() {
        let worker = peer("tester");
        let granted = TrustedPeer {
            m365: M365Grant::parse("General,unlabeled", false).unwrap(),
            ..peer("bob")
        };
        let plain = peer("carol");
        let mut store = TrustStore::default();
        for p in [&worker, &granted, &plain] {
            store.allow(p.clone());
        }
        let workers = [worker.id];
        assert_eq!(
            store.audience_for(&worker.id, &workers),
            Some(Audience::Local)
        );
        assert_eq!(
            store.audience_for(&granted.id, &workers),
            Some(Audience::peer(["General", "unlabeled"]))
        );
        assert_eq!(store.audience_for(&plain.id, &workers), None);
        assert_eq!(store.audience_for(&peer("stranger").id, &workers), None);
        // A worker is local even before it is on the allowlist.
        assert_eq!(
            TrustStore::default().audience_for(&worker.id, &workers),
            Some(Audience::Local)
        );
    }

    #[test]
    fn ticket_round_trips_and_bare_ids_parse() {
        let id = SecretKey::generate().public();
        let ticket = Ticket {
            name: "bob".into(),
            addr: EndpointAddr::new(id).with_ip_addr("127.0.0.1:9".parse().unwrap()),
        };
        let encoded = ticket.encode();
        assert!(encoded.starts_with("p2pa1"));
        assert_eq!(Ticket::parse(&encoded).unwrap(), ticket);
        assert_eq!(
            Ticket::parse(&id.to_string()).unwrap().addr,
            EndpointAddr::new(id)
        );
        assert!(Ticket::parse("p2pa1!!").is_err());
        assert!(Ticket::parse("hello").is_err());
    }

    #[test]
    fn allow_replaces_same_id_or_name_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let mut store = TrustStore::default();
        let bob = peer("bob");
        store.allow(bob.clone());
        store.allow(TrustedPeer {
            can_delegate: true,
            ..bob.clone()
        });
        store.allow(TrustedPeer {
            name: "bob".into(),
            ..peer("x")
        });
        assert_eq!(store.peers.len(), 1);
        assert_ne!(store.peers[0].id, bob.id);
        store.save(&path).unwrap();
        assert_eq!(TrustStore::load(&path).unwrap(), store);
        assert!(store.remove("bob"));
        assert!(!store.remove("bob"));
    }

    fn account(spec: &str) -> GithubAccount {
        GithubAccount::parse(spec).unwrap()
    }

    #[test]
    fn a_peer_proven_as_one_of_the_owners_accounts_counts_as_the_owners_own() {
        let (laptop, desktop, carol) = (peer("laptop"), peer("desktop"), peer("carol"));
        let typed = TrustedPeer {
            github: Some("alice".into()),
            ..peer("typed")
        };
        let mut store = TrustStore::default();
        for p in [&laptop, &desktop, &carol, &typed] {
            store.allow(p.clone());
        }
        // A personal and an enterprise account.
        store.own_accounts = vec![account("alice"), account("ACME.ghe.com/alice_acme")];
        assert_eq!(store.own_accounts[1].host, "acme.ghe.com");
        // GitHub may spell a login in another case.
        assert!(store.prove(&laptop.id, &account("Alice"), 1));
        assert!(store.prove(&desktop.id, &account("acme.ghe.com/Alice_ACME"), 1));
        assert!(store.is_owners_own(&laptop.id));
        assert!(store.is_owners_own(&desktop.id));
        // The same login at another host is someone else's; a typed account proves nothing.
        store.prove(&carol.id, &account("acme.ghe.com/alice"), 1);
        assert!(!store.is_owners_own(&carol.id));
        assert!(!store.is_owners_own(&typed.id));
        // A key that isn't allowlisted proves nothing.
        let stranger = peer("stranger");
        assert!(!store.prove(&stranger.id, &account("alice"), 1));
        assert!(!store.is_owners_own(&stranger.id));
        // A held peer isn't the owner's own until it proves its account again.
        assert!(store.hold(&laptop.id, "GitHub reports alice suspended", 2));
        assert!(!store.is_owners_own(&laptop.id));
        assert!(store.release(&laptop.id));
        assert!(store.is_owners_own(&laptop.id));
        // Proving the same account again isn't news; another one is.
        assert!(!store.prove(&laptop.id, &account("alice"), 3));
        assert!(store.prove(&laptop.id, &account("bob"), 4));
        assert!(!store.is_owners_own(&laptop.id));
    }

    #[test]
    fn a_peer_reviews_and_approves_only_as_the_account_it_proved() {
        let (carol, bob) = (peer("carol"), peer("bob"));
        let mut store = TrustStore::default();
        store.allow(carol.clone());
        store.allow(bob.clone());
        store.prove(&carol.id, &account("carol-gh"), 1);
        // GitHub may spell a login in another case; another login, or the same one at
        // another host, isn't the account it proved.
        assert!(store.reviews_as(&carol.id, "github.com", "Carol-GH"));
        assert!(!store.reviews_as(&carol.id, "github.com", "mallory"));
        assert!(!store.reviews_as(&carol.id, "acme.ghe.com", "carol-gh"));
        // A peer that proved no account reviews as none, whatever it says.
        assert!(!store.reviews_as(&bob.id, "github.com", "bob"));
        // Nor does a held peer, until it proves its account again.
        store.hold(&carol.id, "GitHub reports carol-gh suspended", 2);
        assert!(!store.reviews_as(&carol.id, "github.com", "carol-gh"));
        store.release(&carol.id);
        assert!(store.reviews_as(&carol.id, "github.com", "carol-gh"));
    }

    #[test]
    fn a_held_peer_has_no_grants_until_released_and_keeps_its_owners_edits_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let carol = TrustedPeer {
            can_delegate: true,
            can_control: true,
            shares: vec!["data".into(), "repo".into()],
            m365: M365Grant::parse("General", false).unwrap(),
            agents: vec!["writer".into()],
            ..peer("carol")
        };
        TrustStore::update(&path, |t| {
            t.allow(carol.clone());
            Ok(t.prove(&carol.id, &account("carol-gh"), 1))
        })
        .unwrap();
        let reason = "GitHub no longer finds carol-gh";
        let (held, saved) =
            TrustStore::update(&path, |t| Ok(t.hold(&carol.id, reason, 5))).unwrap();
        assert!(held);
        let entry = saved.get(&carol.id).unwrap();
        assert!(entry.paused && !entry.can_delegate && !entry.can_control);
        assert!(entry.shares.is_empty() && entry.m365.is_none() && entry.agents.is_empty());
        assert_eq!(saved.hold_of(&carol.id).unwrap().reason, reason);
        assert_eq!(saved.review_login(&carol.id, None), None);
        // The held entry is what is saved; listings show what the owner gave it.
        let loaded = TrustStore::load(&path).unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(loaded.unheld(&carol.id).unwrap(), carol);
        // The owner edits its grants meanwhile, as the CLI and web UI do: the change sees
        // them, and they are kept, not given.
        let edited = TrustedPeer {
            shares: vec!["data".into()],
            ..carol.clone()
        };
        let (_, saved) = TrustStore::update(&path, |t| {
            assert_eq!(t.get(&carol.id).unwrap(), &carol);
            t.allow(edited.clone());
            Ok(())
        })
        .unwrap();
        assert!(saved.get(&carol.id).unwrap().shares.is_empty());
        assert!(saved.is_held(&carol.id));
        // A running agent's copy of the allowlist keeps them too.
        let mut live = saved.clone();
        let upgraded = TrustedPeer {
            can_upgrade: true,
            ..edited.clone()
        };
        live.allow(upgraded.clone());
        assert!(!live.get(&carol.id).unwrap().can_upgrade);
        // Proving its account again gives the grants back, as edited.
        let (released, saved) = TrustStore::update(&path, |t| Ok(t.release(&carol.id))).unwrap();
        assert!(released);
        assert_eq!(saved.get(&carol.id).unwrap(), &edited);
        assert_eq!(saved.review_login(&carol.id, None), Some("carol-gh"));
        assert!(live.release(&carol.id));
        assert_eq!(live.get(&carol.id).unwrap(), &upgraded);
        // A pause of the owner's own stays after the hold; removing a peer forgets its proof.
        let mut store = TrustStore::default();
        store.allow(TrustedPeer {
            paused: true,
            ..edited.clone()
        });
        store.prove(&carol.id, &account("carol-gh"), 1);
        store.hold(&carol.id, reason, 6);
        store.release(&carol.id);
        assert!(store.get(&carol.id).unwrap().paused);
        store.hold(&carol.id, reason, 7);
        assert!(store.remove("carol"));
        assert!(store.held.is_empty() && store.proven.is_empty());
    }

    #[test]
    fn github_accounts_parse_only_plain_hosts_and_logins() {
        assert_eq!(account("carol").to_string(), "github.com/carol");
        assert_eq!(
            account(" GHE.Acme.Example/Carol ").to_string(),
            "ghe.acme.example/Carol"
        );
        for bad in [
            "https://github.com/carol",
            "github.com:8443/carol",
            "user@github.com/carol",
            "github.com/carol/x",
            "github.com/-carol",
            "",
        ] {
            assert!(GithubAccount::parse(bad).is_err(), "{bad}");
        }
    }
}
