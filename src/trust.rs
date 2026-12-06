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
    /// The owner explicitly marked this as one of their own peers, rather than a peer
    /// belonging to another person. A missing GitHub account does not imply this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// The peer's GitHub account, as this agent's owner knows it: pull request steps ask it
    /// to review (see [`crate::pulls`]), and a peer on another account than the owner's, or
    /// on none known, is another person's unless `own`: a plan this agent's model makes for
    /// it waits for the owner (see [`crate::plan::Recipients::others_peers`]). Absent: not
    /// known.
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

    /// Who this other person's peer is, if it belongs to another person: its GitHub account,
    /// or its local name when the allowlist has no account for it. The peer is the owner's own
    /// only when `own` says so or its account is `own_login` (regardless of case). The peer
    /// itself is proven by its key in the connection's handshake.
    pub fn other_person(&self, own_login: Option<&str>) -> Option<&str> {
        if self.own {
            return None;
        }
        let Some(login) = self.github.as_deref() else {
            return Some(&self.name);
        };
        match own_login {
            Some(own) if own.eq_ignore_ascii_case(login) => None,
            _ => Some(login),
        }
    }

    /// How an owner-facing sentence names this other person's peer: its local name and, when
    /// known, the GitHub account on its allowlist entry.
    pub fn other_person_label(&self, own_login: Option<&str>) -> Option<String> {
        self.other_person(own_login)?;
        Some(match self.github.as_deref() {
            Some(login) => format!("{} ({login})", self.name),
            None => self.name.clone(),
        })
    }

    /// What the owner confirms before this entry is saved in place of `before` (the entry it
    /// replaces, if any): when it is another person's peer and gets a Microsoft 365 grant it
    /// didn't have (a new grant, other labels or tools, or the peer became another person's),
    /// says what the peer gets as the owner. Its account is named when known. None: nothing
    /// new reaches another person.
    pub fn m365_as_you(
        &self,
        before: Option<&TrustedPeer>,
        own_login: Option<&str>,
    ) -> Option<String> {
        let grant = self.m365.as_ref()?;
        let login = self.other_person(own_login)?;
        let had = before.filter(|b| b.other_person(own_login) == Some(login));
        if had.and_then(|b| b.m365.as_ref()) == Some(grant) {
            return None;
        }
        Some(format!(
            "{} can receive your Microsoft 365 content labeled {}{}",
            self.other_person_label(own_login)
                .expect("the peer is another person's"),
            grant.labels.join(", "),
            if grant.tools {
                ", and use Work IQ as you"
            } else {
                ""
            }
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Distinguishes allowlists saved before peers needed an explicit `own` mark from
    /// new stores. `None` is a legacy store, to be migrated once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_owners_migrated: Option<bool>,
}

impl Default for TrustStore {
    fn default() -> Self {
        Self {
            peers: Vec::new(),
            ignored: BTreeSet::new(),
            control_scopes: BTreeMap::new(),
            peer_owners_migrated: Some(true),
        }
    }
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
    pub fn update<T>(
        path: &Path,
        change: impl FnOnce(&mut TrustStore) -> Result<T>,
    ) -> Result<(T, TrustStore)> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut trust = Self::load(path)?;
        let out = change(&mut trust)?;
        trust.save(path)?;
        Ok((out, trust))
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

    /// Whether the entry that `allow` would replace is explicitly marked as the owner's own.
    pub fn own_of(&self, id: &EndpointId, name: &str) -> bool {
        self.replaced(id, name).is_some_and(|p| p.own)
    }

    /// The factory agents granted to the peer that `allow` would replace (see
    /// [`TrustedPeer::agents`]), so changing a peer's other rights keeps them.
    pub fn agents_of(&self, id: &EndpointId, name: &str) -> Vec<String> {
        self.replaced(id, name)
            .map(|p| p.agents.clone())
            .unwrap_or_default()
    }

    /// The entry `allow` would replace: the one with id `id`, else the one named `name`.
    pub fn replaced(&self, id: &EndpointId, name: &str) -> Option<&TrustedPeer> {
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

    /// Adds or updates a peer; an existing entry with the same id or name is replaced.
    pub fn allow(&mut self, mut peer: TrustedPeer) {
        // Updating grants does not resume a peer.
        peer.paused |= self.get(&peer.id).is_some_and(|p| p.paused);
        self.ignored.remove(&peer.id);
        self.peers
            .retain(|p| p.id != peer.id && p.name != peer.name);
        self.peers.push(peer);
        self.peers.sort_by(|a, b| a.name.cmp(&b.name));
    }

    /// Once, for an allowlist saved before accountless peers failed closed: keeps peers with
    /// no GitHub account as the owner's own when they already used an MCP offer or Microsoft
    /// 365 grant, or are a known owner peer. Returns their names and records completion even
    /// when none needed the mark.
    pub fn upgrade_peer_owners(
        &mut self,
        shares: &crate::shares::ShareStore,
        known_own: &[EndpointId],
    ) -> Vec<String> {
        let legacy = self.peer_owners_migrated != Some(true);
        self.peer_owners_migrated = Some(true);
        let mut marked = Vec::new();
        for peer in &mut self.peers {
            let known = known_own.contains(&peer.id);
            if peer.own || (!known && peer.github.is_some()) {
                continue;
            }
            let used_offer = peer.can_delegate
                && shares.shares.iter().any(|share| {
                    peer.shares.contains(&share.name)
                        && share.mcp.values().any(|server| {
                            server.offered(crate::shares::effective_access(
                                peer.access,
                                share.max_access,
                            ))
                        })
                });
            if known || (legacy && (used_offer || peer.m365.is_some())) {
                peer.own = true;
                marked.push(peer.name.clone());
            }
        }
        marked.sort();
        marked
    }

    /// Refuses a key without notices, taking back any allowlist entry for that key.
    pub fn ignore(&mut self, id: EndpointId) {
        self.peers.retain(|p| p.id != id);
        self.control_scopes.remove(&id.to_string());
        self.ignored.insert(id);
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
        self.peers.len() != before
    }
}

/// Runs the one-time accountless-peer migration and persists it. The returned peers can be
/// applied to a running agent, and the text is one feed/terminal item naming every peer kept.
pub fn upgrade_profile_peer_owners(
    profile: &crate::profile::Profile,
) -> Result<Option<(String, Vec<TrustedPeer>)>> {
    if !profile.trust_path().exists() {
        return Ok(None);
    }
    let shares = profile.shares()?;
    let known_own = match profile.config.owner.as_deref() {
        Some(_) => vec![profile.account_profile()?.identity()?.public()],
        None => Vec::new(),
    };
    let (names, trust) =
        profile.update_trust(|trust| Ok(trust.upgrade_peer_owners(&shares, &known_own)))?;
    if names.is_empty() {
        return Ok(None);
    }
    let peers = names
        .iter()
        .filter_map(|name| trust.get_by_name(name).cloned())
        .collect();
    Ok(Some((
        format!(
            "Peers that already used an MCP server or Microsoft 365 grant without an owner \
             mark, plus known owner connections, are marked as your own: {}. Review them \
             under Peers; an accountless peer not marked there is another person's and needs \
             an explicit MCP offer and confirmation for Microsoft 365.",
            names.join(", ")
        ),
        peers,
    )))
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
            own: false,
            github: None,
            agents: Vec::new(),
        }
    }

    #[test]
    fn a_microsoft_365_grant_to_another_persons_peer_says_whose_account_gets_what() {
        let grant = M365Grant::from_labels(["General", "Public"], true).unwrap();
        let mut own = peer("laptop");
        own.m365 = Some(grant.clone());
        let no_account = "laptop can receive your Microsoft 365 content labeled General, Public, and use \
             Work IQ as you";
        assert_eq!(
            own.m365_as_you(None, Some("alice")).as_deref(),
            Some(no_account),
            "a missing account is not the owner's own"
        );
        own.own = true;
        assert_eq!(own.m365_as_you(None, Some("alice")), None);
        own.own = false;
        own.github = Some("Alice".into());
        assert_eq!(own.m365_as_you(None, Some("alice")), None);

        let mut bob = peer("bob-laptop");
        bob.github = Some("bob".into());
        assert_eq!(bob.m365_as_you(None, Some("alice")), None, "no grant");
        bob.m365 = Some(grant.clone());
        let said = "bob-laptop (bob) can receive your Microsoft 365 content labeled General, \
                    Public, and use Work IQ as you";
        assert_eq!(bob.m365_as_you(None, Some("alice")).as_deref(), Some(said));
        // The same grant again isn't asked again; other labels, or a new person, are.
        assert_eq!(bob.m365_as_you(Some(&bob.clone()), Some("alice")), None);
        let mut narrower = bob.clone();
        narrower.m365 = Some(M365Grant::from_labels(["General"], false).unwrap());
        assert_eq!(
            narrower.m365_as_you(Some(&bob), Some("alice")).as_deref(),
            Some("bob-laptop (bob) can receive your Microsoft 365 content labeled General")
        );
        let mut before = bob.clone();
        before.github = None;
        assert_eq!(
            bob.m365_as_you(Some(&before), Some("alice")).as_deref(),
            Some(said)
        );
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
    fn a_legacy_accountless_peer_is_marked_own_only_when_it_already_used_account_access() {
        let dir = tempfile::tempdir().unwrap();
        let mut shares = crate::shares::ShareStore::with_data(dir.path().join("data"));
        shares.add("repo", dir.path(), Access::ReadOnly).unwrap();
        let mut server = crate::mcp::McpServer::remote("https://t.example/mcp", false);
        server.access = Access::ReadOnly;
        shares.add_mcp("repo", "tickets", server).unwrap();
        let mut granted = peer("granted");
        granted.m365 = M365Grant::parse("Public", true).unwrap();
        let mut offered = peer("offered");
        offered.can_delegate = true;
        offered.shares = vec!["repo".into()];
        let mut foreign = peer("foreign");
        foreign.github = Some("bob".into());
        foreign.m365 = M365Grant::parse("Public", false).unwrap();
        let known = peer("worker");
        let mut plain = peer("plain");
        plain.can_delegate = true;
        plain.shares = vec!["data".into()];
        let mut store = TrustStore {
            peers: vec![
                offered.clone(),
                foreign.clone(),
                granted.clone(),
                known.clone(),
                plain.clone(),
            ],
            peer_owners_migrated: None,
            ..Default::default()
        };

        assert_eq!(
            store.upgrade_peer_owners(&shares, &[known.id]),
            ["granted", "offered", "worker"]
        );
        assert!(store.get_by_name("granted").unwrap().own);
        assert!(store.get_by_name("offered").unwrap().own);
        assert!(store.get_by_name("worker").unwrap().own);
        assert!(!store.get_by_name("plain").unwrap().own);
        assert!(!store.get_by_name("foreign").unwrap().own);
        assert!(store.upgrade_peer_owners(&shares, &[known.id]).is_empty());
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
}
