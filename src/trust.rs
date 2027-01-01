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
use crate::settings_history::{self, Origin, Values};
use crate::workiq::content::Audience;

/// The settings history's key for an allowlisted peer, before its endpoint ID (see
/// [`PeerSettings`]).
pub const PEER_SETTING: &str = "peer.";

/// What an allowlisted peer may do, as the settings history records it (#2622, see
/// [`crate::settings_history`]): its entry's grants, with the marks the allowlist keeps of it
/// elsewhere. Not its addresses, nor what it tells of itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSettings {
    pub name: String,
    pub can_delegate: bool,
    pub can_upgrade: bool,
    pub can_control: bool,
    pub paused: bool,
    pub tasks_per_hour: u32,
    pub access: Access,
    pub shares: Vec<String>,
    pub m365: Option<M365Grant>,
    pub own: bool,
    pub github: Option<String>,
    pub agents: Vec<String>,
    /// Whether it is another person's peer.
    pub other_person: bool,
    /// Whether it gets this machine's readings, as another person's peer.
    pub machine_readings: bool,
    pub follow_ups_carry_turns: bool,
    /// What its control grant covers.
    pub control_scope: ControlScope,
    /// Whether this agent may start its Microsoft Dev Box.
    pub devbox_wake: bool,
}

pub const DEFAULT_TASKS_PER_HOUR: u32 = 20;

/// The tasks an hour a new allowlist entry for another person's peer may delegate (#1211).
pub const OTHER_PERSON_TASKS_PER_HOUR: u32 = 5;

/// The tasks an hour one of the owner's own peers (`proofkin peers allow --own`) may delegate
/// unless its owner sets a limit of its own (#2205): enough for a boss's plans' model steps
/// and pull request steps in an hour.
pub const OWN_TASKS_PER_HOUR: u32 = 60;

fn default_tasks_per_hour() -> u32 {
    DEFAULT_TASKS_PER_HOUR
}

/// What a new allowlist entry may do unless its owner chooses otherwise (#1211): today's
/// defaults for the owner's own peers, least privilege for another person's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultGrant {
    pub access: Access,
    pub tasks_per_hour: u32,
    pub can_upgrade: bool,
    pub can_control: bool,
}

impl DefaultGrant {
    /// The defaults for a peer that is `other_person`'s machine, or the owner's own.
    pub fn for_peer(other_person: bool) -> Self {
        if other_person {
            Self {
                access: Access::WorkspaceWrite,
                tasks_per_hour: OTHER_PERSON_TASKS_PER_HOUR,
                can_upgrade: false,
                can_control: false,
            }
        } else {
            Self {
                access: Access::ReadOnly,
                tasks_per_hour: DEFAULT_TASKS_PER_HOUR,
                can_upgrade: false,
                can_control: false,
            }
        }
    }

    /// [`Self::for_peer`] for an entry the owner marked as their own (`own`, `proofkin peers
    /// allow --own`) or not: one of the owner's own delegates up to [`OWN_TASKS_PER_HOUR`]
    /// tasks an hour (#2205). Another person's peer keeps least privilege.
    pub fn for_entry(other_person: bool, own: bool) -> Self {
        let mut grant = Self::for_peer(other_person);
        if own && !other_person {
            grant.tasks_per_hour = OWN_TASKS_PER_HOUR;
        }
        grant
    }
}

/// Whether giving `access` to a peer needs its owner's explicit choice that it allows shell
/// commands: full access for another person's peer does (#1211).
pub fn needs_shell_consent(access: Access, other_person: bool) -> bool {
    other_person && access == Access::Full
}

/// Why full access for another person's peer is refused without that choice.
pub const SHELL_CONSENT: &str = "full access lets another person's tasks run shell commands \
    on this machine (in an offline sandbox); choose it explicitly to allow that";

/// A key a successor statement replaced (see [`crate::keys::KeySuccessor`]): it works as its
/// successor until `until`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retiring {
    pub successor: EndpointId,
    /// When it stops working, in Unix seconds.
    pub until: u64,
}

/// What a revocation dropped (see [`TrustStore::apply_revocation`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dropped {
    /// The names of the allowlist entries it dropped.
    pub names: Vec<String>,
    /// Every key it dropped, with old keys that worked as those entries.
    pub ids: Vec<EndpointId>,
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
    /// belonging to another person (see [`TrustStore::owns`]). A missing GitHub account does
    /// not imply this, nor does a typed one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// The peer's GitHub account, as this agent's owner typed it. It isn't checked, so it is only
    /// shown: pull request steps ask the account the peer proved (see
    /// [`TrustStore::review_login`]), a typed account that disagrees is flagged, and it never
    /// makes the peer the owner's own (see [`TrustStore::owns`]). Absent: not known.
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

/// A GitHub login as typed: without blanks or a leading `@`.
fn bare_login(login: &str) -> &str {
    login.trim().trim_start_matches('@')
}

/// What makes a peer the owner's own besides its allowlist (see [`TrustStore::owns`]): the
/// GitHub account the owner's profile signs in with, and the endpoint IDs of the owner's
/// digital workers and, for a digital worker, of its owner's agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Own {
    pub account: Option<ProvenGithub>,
    pub peers: Vec<EndpointId>,
}

impl Own {
    /// `profile`'s owner's (the profile's, or a digital worker's owner's): its GitHub
    /// account, its digital workers and, for a digital worker, the owner's own agent.
    /// What can't be read counts as nobody's.
    pub fn of(profile: &crate::profile::Profile) -> Self {
        Self::read(&profile.reload().unwrap_or_else(|_| profile.clone()))
    }

    /// [`Self::of`], for what must not go by an older profile: one that can't be read now
    /// counts as nobody's.
    pub fn now(profile: &crate::profile::Profile) -> Self {
        profile
            .reload()
            .map_or_else(|_| Self::default(), |profile| Self::read(&profile))
    }

    /// [`Self::of`], for `profile` as it was read.
    fn read(profile: &crate::profile::Profile) -> Self {
        let Ok(owner) = profile.account_profile() else {
            return Self::default();
        };
        let account =
            owner
                .config
                .github
                .as_ref()
                .map(
                    |crate::profile::GithubAuth::Gh { user, host }| ProvenGithub {
                        login: user.clone(),
                        host: host.clone(),
                    },
                );
        // A worker whose key can't be read counts as nobody's; the others stay the owner's.
        let mut peers: Vec<EndpointId> = crate::workers::workers_of(&owner)
            .unwrap_or_default()
            .iter()
            .filter_map(|w| w.identity().ok().map(|key| key.public()))
            .collect();
        if owner.name != profile.name
            && let Ok(key) = owner.identity()
        {
            peers.push(key.public());
        }
        Self { account, peers }
    }
}

impl TrustedPeer {
    pub fn addr(&self) -> EndpointAddr {
        EndpointAddr::from_parts(self.id, self.addrs.iter().cloned())
    }

    /// The GitHub login typed for this peer (see [`Self::github`]), without blanks or a leading
    /// `@`: only shown, never checked.
    pub fn typed_login(&self) -> Option<&str> {
        self.github
            .as_deref()
            .map(bare_login)
            .filter(|login| !login.is_empty())
    }

    /// How an owner-facing sentence names this peer when it is another person's: its local
    /// name and, when typed, the GitHub account on its allowlist entry.
    pub fn label(&self) -> String {
        match self.github.as_deref() {
            Some(login) => format!("{} ({login})", self.name),
            None => self.name.clone(),
        }
    }

    /// What the owner confirms before this entry is saved in place of `before` (the entry it
    /// replaces, if any): when it is another person's peer and gets a Microsoft 365 grant it
    /// didn't have (a new grant, other labels or tools, or the peer became another person's),
    /// says what the peer gets as the owner. Its account is named when typed. `own`, and the
    /// flag that goes with `before`, say whether each is the owner's own, as
    /// [`TrustStore::owns_entry`] tells it. None: nothing new reaches another person.
    pub fn m365_as_you(&self, own: bool, before: Option<(&TrustedPeer, bool)>) -> Option<String> {
        let grant = self.m365.as_ref()?;
        if own {
            return None;
        }
        let had = before
            .filter(|(b, own_before)| !own_before && b.typed_login() == self.typed_login())
            .map(|(b, _)| b);
        if had.and_then(|b| b.m365.as_ref()) == Some(grant) {
            return None;
        }
        Some(format!(
            "{} can receive your Microsoft 365 content labeled {}{}",
            self.label(),
            grant.labels.join(", "),
            if grant.tools {
                ", and use Work IQ as you"
            } else {
                ""
            }
        ))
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
    /// The GitHub accounts peers proved to this agent, by endpoint ID (#1204): the one record
    /// of them, which reviews, the owner's own peers (see [`TrustStore::owns`]) and linked
    /// repositories' folders (see [`crate::repo_access`]) all go by.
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
    /// Peers that are another person's machines, not the owner's own (#1211): new entries
    /// for them get least privilege by default (see [`DefaultGrant`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub others: BTreeSet<EndpointId>,
    /// Other people's peers the owner shares this machine's readings with (#1214): its
    /// processor readings and machine history. The owner's own peers always get them; another
    /// person's peer gets only its free slots and whether there's room, unless listed here.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub machine_readings: BTreeSet<EndpointId>,
    /// Peers the owner's chat follow-ups go to without the conversation's turns (#2061): the
    /// owner turned off that follow-ups may carry them. A question to any other peer's agent
    /// carries the turns of its conversation that peer answered (see
    /// [`crate::chats::context`]).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub follow_ups_without_turns: BTreeSet<EndpointId>,
    /// Each peer's recovery key, by its endpoint ID, as its first hello told it: a
    /// revocation that recovery key signs drops the peer (see [`Self::apply_revocation`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recovery: BTreeMap<String, EndpointId>,
    /// Each peer's operating system (`linux`, `windows`, `macos`), by its endpoint ID, as its
    /// last hello told it (#1781): kept while it is offline, for the plan check's warning of
    /// steps asking for runs on one no member of their squad runs. Older peers tell none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub os: BTreeMap<String, String>,
    /// What each peer's last hello told of its machine, by its endpoint ID (#2311, #886):
    /// whether it is company-managed and the Microsoft Dev Box it is, each as the peer found it
    /// out or its owner set it. Kept while it is offline. A peer whose hello tells neither, as
    /// an older peer's, has none: it is unknown, with no Dev Box.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub devices: BTreeMap<String, crate::device::Facts>,
    /// Peers whose Microsoft Dev Box this agent may start (#886, see [`crate::devbox_wake`]):
    /// the owner turned waking on for each (`proofkin peers devbox-wake NAME on`). It is off
    /// for every other peer.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub devbox_wake: BTreeSet<EndpointId>,
    /// Keys a successor statement replaced, by endpoint ID: each works as its successor's
    /// entry until its grace period ends (see [`Self::apply_successors`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub retiring: BTreeMap<String, Retiring>,
    /// Distinguishes allowlists saved before the owner's own peers delegated up to
    /// [`OWN_TASKS_PER_HOUR`] tasks an hour by default (#2205) from new stores. `None` is such
    /// a store: [`TrustStore::load`] raises its own peers' limits that were the old default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_limits_raised: Option<bool>,
    /// Where the one-time migration of the marks of the owner's own stands (see
    /// [`Self::upgrade_own_marks`]).
    #[serde(flatten)]
    pub own_marks: OwnMarks,
}

/// What the one-time migration of the marks of the owner's own keeps (#1325, see
/// [`TrustStore::upgrade_own_marks`]), in the allowlist's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnMarks {
    /// Peers v0.55.1's `proofkin join` recorded as this profile's owner's own (the boss a
    /// machine invite set it up for), in a list of their own, before that mark became
    /// [`TrustedPeer::own`]: read from an allowlist saved before, moved to that mark as it is
    /// loaded (see [`TrustStore::load`]), and never saved again.
    #[serde(default, rename = "own", skip_serializing)]
    joined: BTreeSet<EndpointId>,
    /// The peers [`TrustStore::load`] marked as the owner's own from `joined`, until
    /// [`TrustStore::upgrade_own_marks`] names them in the feed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    own_moved: BTreeSet<EndpointId>,
    /// Distinguishes allowlists saved before a typed GitHub login stopped making a peer the
    /// owner's own from new stores. `None` is such a store, whose peers typed with the
    /// owner's login [`TrustStore::upgrade_own_marks`] marks as the owner's own, once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    own_marks_migrated: Option<bool>,
}

impl Default for OwnMarks {
    fn default() -> Self {
        Self {
            joined: BTreeSet::new(),
            own_moved: BTreeSet::new(),
            own_marks_migrated: Some(true),
        }
    }
}

impl Default for TrustStore {
    fn default() -> Self {
        Self {
            peers: Vec::new(),
            ignored: BTreeSet::new(),
            control_scopes: BTreeMap::new(),
            peer_owners_migrated: Some(true),
            proven: BTreeMap::new(),
            held: BTreeMap::new(),
            own_accounts: Vec::new(),
            others: BTreeSet::new(),
            machine_readings: BTreeSet::new(),
            follow_ups_without_turns: BTreeSet::new(),
            recovery: BTreeMap::new(),
            os: BTreeMap::new(),
            devices: BTreeMap::new(),
            devbox_wake: BTreeSet::new(),
            retiring: BTreeMap::new(),
            own_limits_raised: Some(true),
            own_marks: OwnMarks::default(),
        }
    }
}

/// A GitHub account a peer proved it signs in with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenGithub {
    pub login: String,
    #[serde(default = "default_github_host")]
    pub host: String,
}

fn default_github_host() -> String {
    crate::profile::DEFAULT_GITHUB_HOST.to_owned()
}

impl TrustStore {
    /// Reads the allowlist at `path`, empty when there is none (see [`TrustStore::read`]).
    pub fn load(path: &Path) -> Result<Self> {
        Ok(Self::read(path)?.unwrap_or_default())
    }

    /// Reads the allowlist at `path`; None when there is no such file. Peers v0.55.1's `proofkin
    /// join` recorded as the owner's own in a list of their own get the one mark
    /// [`TrustedPeer::own`] (see [`OwnMarks`]), and the owner's own peers of an allowlist saved
    /// before #2205 that had the old default limit get [`OWN_TASKS_PER_HOUR`].
    pub fn read(path: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let mut trust: Self =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        trust.move_joined();
        trust.raise_own_limits();
        Ok(Some(trust))
    }

    /// Once, for an allowlist saved before #2205: the owner's own peers whose hourly limit is
    /// the old default, which no owner chose, delegate up to [`OWN_TASKS_PER_HOUR`] tasks an
    /// hour. A limit of their own stays.
    fn raise_own_limits(&mut self) {
        if self.own_limits_raised.replace(true) == Some(true) {
            return;
        }
        for peer in &mut self.peers {
            if peer.own
                && !self.others.contains(&peer.id)
                && peer.tasks_per_hour == DEFAULT_TASKS_PER_HOUR
            {
                peer.tasks_per_hour = OWN_TASKS_PER_HOUR;
            }
        }
    }

    /// Marks each peer v0.55.1's `proofkin join` recorded as the owner's own, unless the
    /// owner marked it as another person's (#1211), and remembers those it marked for the
    /// feed.
    fn move_joined(&mut self) {
        for id in std::mem::take(&mut self.own_marks.joined) {
            if self.others.contains(&id) {
                continue;
            }
            if let Some(peer) = self.peers.iter_mut().find(|p| p.id == id)
                && !peer.own
            {
                peer.own = true;
                self.own_marks.own_moved.insert(id);
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        writeln!(bytes)?;
        crate::store::write_atomic(path, &bytes)
    }

    /// Loads, changes and saves the allowlist under its lock, so the CLI and web UI
    /// do not overwrite each other's changes. Returns the result and the saved list.
    /// While `change` runs, held peers' entries have their grants back, so it edits the
    /// grants they get when they prove their account again. The settings history records
    /// what it changed as Proofkin's own change: [`TrustStore::update_from`] says who made it.
    pub fn update<T>(
        path: &Path,
        change: impl FnOnce(&mut TrustStore) -> Result<T>,
    ) -> Result<(T, TrustStore)> {
        Self::update_from(path, &Origin::automatic(), change)
    }

    /// [`TrustStore::update`], recording each peer whose settings it changes (see
    /// [`PeerSettings`]) in the settings history as changed by `origin`.
    pub fn update_from<T>(
        path: &Path,
        origin: &Origin,
        change: impl FnOnce(&mut TrustStore) -> Result<T>,
    ) -> Result<(T, TrustStore)> {
        let _lock = crate::store::FileLock::acquire(path)?;
        let mut trust = Self::load(path)?;
        let before = trust.setting_values();
        trust.open_holds();
        let out = change(&mut trust)?;
        trust.close_holds();
        // Read with every hold open, a hold `change` placed too: a hold takes a peer's grants
        // only until it proves its account again, so it changes none of its settings.
        let after = trust.setting_values();
        trust.save(path)?;
        if let Some(dir) = path.parent() {
            settings_history::record(dir, origin, &before, &after);
        }
        Ok((out, trust))
    }

    /// What allowlisted peer `id` may do, as the settings history records it; None when it
    /// isn't on the allowlist. A held peer's are the grants it gets back once it proves its
    /// account again.
    pub fn peer_settings(&self, id: &EndpointId) -> Option<PeerSettings> {
        let mut opened = self.clone();
        opened.open_holds();
        opened.settings_as_open(id)
    }

    /// Each allowlisted peer's settings as the settings history records them, under
    /// `peer.ID` (see [`TrustStore::peer_settings`]).
    pub fn setting_values(&self) -> Values {
        let mut opened = self.clone();
        opened.open_holds();
        opened.values_as_open()
    }

    fn values_as_open(&self) -> Values {
        self.peers
            .iter()
            .filter_map(|peer| {
                let settings = self.settings_as_open(&peer.id)?;
                let value = serde_json::to_value(settings).ok()?;
                Some((format!("{PEER_SETTING}{}", peer.id), value))
            })
            .collect()
    }

    /// What allowlisted peer `id` may do, as the settings history records it, read inside
    /// [`TrustStore::update`]'s change, while held peers' grants are back (see
    /// [`TrustStore::peer_settings`]).
    pub fn peer_settings_in_update(&self, id: &EndpointId) -> Option<PeerSettings> {
        self.settings_as_open(id)
    }

    fn settings_as_open(&self, id: &EndpointId) -> Option<PeerSettings> {
        let peer = self.peers.iter().find(|p| &p.id == id)?;
        Some(PeerSettings {
            name: peer.name.clone(),
            can_delegate: peer.can_delegate,
            can_upgrade: peer.can_upgrade,
            can_control: peer.can_control,
            paused: peer.paused,
            tasks_per_hour: peer.tasks_per_hour,
            access: peer.access,
            shares: peer.shares.clone(),
            m365: peer.m365.clone(),
            own: peer.own,
            github: peer.github.clone(),
            agents: peer.agents.clone(),
            other_person: self.others.contains(id),
            machine_readings: self.machine_readings.contains(id),
            follow_ups_carry_turns: !self.follow_ups_without_turns.contains(id),
            control_scope: self.control_scope(id),
            devbox_wake: self.devbox_wake.contains(id),
        })
    }

    /// Gives allowlisted peer `id` the settings `settings` (see [`PeerSettings`]), as a
    /// restore from the settings history sets them back. Refused when it isn't on the
    /// allowlist, or when another peer has their name now (see
    /// [`TrustStore::settings_refused`]).
    pub fn set_peer_settings(&mut self, id: &EndpointId, settings: &PeerSettings) -> Result<()> {
        if let Some(why) = self.settings_refused(id, settings) {
            return Err(settings_history::NotRestorable::Refused(why).into());
        }
        let peer = self
            .peers
            .iter_mut()
            .find(|p| &p.id == id)
            .ok_or_else(|| anyhow!("not on the allowlist"))?;
        peer.name.clone_from(&settings.name);
        peer.can_delegate = settings.can_delegate;
        peer.can_upgrade = settings.can_upgrade;
        peer.can_control = settings.can_control;
        peer.paused = settings.paused;
        peer.tasks_per_hour = settings.tasks_per_hour;
        peer.access = settings.access;
        peer.shares.clone_from(&settings.shares);
        peer.m365.clone_from(&settings.m365);
        peer.own = settings.own;
        peer.github.clone_from(&settings.github);
        peer.agents.clone_from(&settings.agents);
        self.set_other_person(*id, settings.other_person);
        self.set_machine_readings(*id, settings.machine_readings);
        self.set_follow_ups_carry_turns(*id, settings.follow_ups_carry_turns);
        self.set_control_scope(id, settings.control_scope);
        self.set_devbox_wake(*id, settings.devbox_wake);
        Ok(())
    }

    /// Why allowlisted peer `id` can't be given `settings` back now, if it can't: another
    /// peer on the allowlist has their name, and two entries of one name would make the
    /// allowlist and the live one disagree.
    pub fn settings_refused(&self, id: &EndpointId, settings: &PeerSettings) -> Option<String> {
        self.peers
            .iter()
            .find(|p| &p.id != id && p.name == settings.name)
            .map(|p| {
                format!(
                    "another peer on the allowlist is named {} now: rename it first",
                    p.name
                )
            })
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
        self.get_at(id, crate::runs::unix_now())
    }

    /// The entry `id` works as at `now` (Unix seconds): its own, or for a key a successor
    /// statement replaced, its successor's until the grace period ends.
    pub fn get_at(&self, id: &EndpointId, now: u64) -> Option<&TrustedPeer> {
        if let Some(peer) = self.peers.iter().find(|p| &p.id == id) {
            return Some(peer);
        }
        if self.retiring.is_empty() {
            return None;
        }
        let retiring = self.retiring.get(&id.to_string())?;
        if now >= retiring.until {
            return None;
        }
        self.peers.iter().find(|p| p.id == retiring.successor)
    }

    /// The keys that still work as `id`'s entry until their grace period ends.
    pub fn retiring_for(&self, id: &EndpointId) -> Vec<EndpointId> {
        self.retiring
            .iter()
            .filter(|(_, r)| &r.successor == id)
            .filter_map(|(old, _)| old.parse().ok())
            .collect()
    }

    /// Whether `id` is another person's peer, not the owner's own (#1211).
    pub fn is_other_person(&self, id: &EndpointId) -> bool {
        self.others.contains(id)
    }

    /// Marks `id` as another person's peer, or as the owner's own.
    pub fn set_other_person(&mut self, id: EndpointId, other_person: bool) {
        if other_person {
            self.others.insert(id);
        } else {
            self.others.remove(&id);
        }
    }

    /// Marks the allowlisted peer `id` as one of the owner's own ([`TrustedPeer::own`]), which
    /// also takes back a mark that it is another person's, or as not the owner's own. Gives its
    /// entry's name; None when it isn't on the allowlist.
    pub fn set_own(&mut self, id: &EndpointId, own: bool) -> Option<String> {
        let peer = self.peers.iter_mut().find(|p| &p.id == id)?;
        peer.own = own;
        let name = peer.name.clone();
        if own {
            self.others.remove(id);
        } else {
            self.own_marks.own_moved.remove(id);
        }
        Some(name)
    }

    /// Whether `id` gets this machine's readings (#1214): the owner's own peers do, and
    /// another person's peer only once the owner opts it in. A key a successor statement
    /// replaced goes as its successor.
    pub fn shares_machine_readings(&self, id: &EndpointId) -> bool {
        !self.readings_withheld().contains(id)
    }

    /// Opts another person's peer `id` in to this machine's readings, or back out.
    pub fn set_machine_readings(&mut self, id: EndpointId, share: bool) {
        if share {
            self.machine_readings.insert(id);
        } else {
            self.machine_readings.remove(&id);
        }
    }

    /// The peers this machine's readings are withheld from: other people's peers the owner
    /// didn't opt in, with the old keys that still work as them.
    pub fn readings_withheld(&self) -> BTreeSet<EndpointId> {
        let mut withheld = BTreeSet::new();
        for id in self.others.difference(&self.machine_readings) {
            withheld.insert(*id);
            withheld.extend(self.retiring_for(id));
        }
        withheld
    }

    /// Whether the owner's chat follow-ups to `id` may carry the turns of their conversation it
    /// answered (#2061): they may for every peer, the owner's own and another person's alike,
    /// until the owner turns that off. A key a successor statement replaced goes as its
    /// successor.
    pub fn follow_ups_carry_turns(&self, id: &EndpointId) -> bool {
        let id = self.get(id).map_or(*id, |p| p.id);
        !self.follow_ups_without_turns.contains(&id)
    }

    /// Lets the owner's chat follow-ups to `id` carry the turns it answered, or turns that off.
    pub fn set_follow_ups_carry_turns(&mut self, id: EndpointId, carry: bool) {
        if carry {
            self.follow_ups_without_turns.remove(&id);
        } else {
            self.follow_ups_without_turns.insert(id);
        }
    }

    /// Records `recovery` as the allowlisted peer `id`'s recovery key, the first time its
    /// hello tells one; one already recorded is never replaced. Says whether it recorded it.
    pub fn remember_recovery(&mut self, id: &EndpointId, recovery: EndpointId) -> bool {
        if recovery == *id
            || !self.peers.iter().any(|p| &p.id == id)
            || self.recovery.contains_key(&id.to_string())
        {
            return false;
        }
        self.recovery.insert(id.to_string(), recovery);
        true
    }

    /// Records `os` as the operating system the allowlisted peer `id`'s hello told, in lower
    /// case, replacing the one it told before. A name that isn't one (empty, over 32
    /// characters, or anything but letters, digits and `_`) is left out. Says whether it
    /// changed what is recorded.
    pub fn remember_os(&mut self, id: &EndpointId, os: &str) -> bool {
        let os = os.to_ascii_lowercase();
        if os.is_empty()
            || os.len() > 32
            || !os.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || !self.peers.iter().any(|p| &p.id == id)
            || self.os.get(&id.to_string()) == Some(&os)
        {
            return false;
        }
        self.os.insert(id.to_string(), os);
        true
    }

    /// The operating system the allowlisted peer `name` last told, if it told one.
    pub fn os_of(&self, name: &str) -> Option<&str> {
        let peer = self.get_by_name(name)?;
        self.os.get(&peer.id.to_string()).map(String::as_str)
    }

    /// Records what the allowlisted peer `id`'s hello told of its machine (see
    /// [`crate::device`]), in place of what it told before: a hello that tells neither fact, as
    /// an older peer's, leaves it unknown and with no Dev Box. A fact that tells nothing (an
    /// unknown management, a Dev Box whose names aren't ones) counts as not told. Says whether it
    /// changed what is recorded.
    pub fn remember_device(&mut self, id: &EndpointId, facts: crate::device::Facts) -> bool {
        if !self.peers.iter().any(|p| &p.id == id) {
            return false;
        }
        let key = id.to_string();
        let facts = facts.cleaned();
        if facts.is_empty() {
            return self.devices.remove(&key).is_some();
        }
        self.devices.insert(key, facts.clone()) != Some(facts)
    }

    /// What the allowlisted peer `name` last told of its machine: none when it told nothing, as
    /// an older peer, or isn't on the allowlist.
    pub fn device_facts(&self, name: &str) -> Option<&crate::device::Facts> {
        let peer = self.get_by_name(name)?;
        self.devices.get(&peer.id.to_string())
    }

    /// Whether the allowlisted peer `name` last told its machine is company-managed: unknown
    /// when it didn't say.
    pub fn management_of(&self, name: &str) -> crate::device::Management {
        self.device_facts(name)
            .map_or(crate::device::Management::Unknown, |f| f.management())
    }

    /// [`Self::management_of`] the peer `id`, by its endpoint ID.
    pub fn management_by_id(&self, id: &EndpointId) -> crate::device::Management {
        self.devices
            .get(&id.to_string())
            .map_or(crate::device::Management::Unknown, |f| f.management())
    }

    /// The Microsoft Dev Box the allowlisted peer `name` last told its machine is, if any.
    pub fn devbox_of(&self, name: &str) -> Option<&crate::device::DevBox> {
        self.device_facts(name)?.devbox()
    }

    /// Whether this agent may start the allowlisted peer `id`'s Microsoft Dev Box (#886): only
    /// once the owner turned that on for it. A key a successor statement replaced goes as its
    /// successor.
    pub fn wakes_devbox(&self, id: &EndpointId) -> bool {
        self.get(id)
            .is_some_and(|peer| self.devbox_wake.contains(&peer.id))
    }

    /// Lets this agent start peer `id`'s Microsoft Dev Box, or takes that back.
    pub fn set_devbox_wake(&mut self, id: EndpointId, wake: bool) {
        if wake {
            self.devbox_wake.insert(id);
        } else {
            self.devbox_wake.remove(&id);
        }
    }

    /// Moves the trust and grants of each key the successor statements in `chain` replace
    /// to its successor, at `now` (Unix seconds); the old key works as the new one until the
    /// statement's grace period ends. Every statement must be signed by its old key, and
    /// each one's old key be the one before's new key. Statements for keys this allowlist
    /// never had are skipped, as are those it already applied, and a new key allowlisted
    /// already keeps its own entry; gives the names of the entries that moved.
    pub fn apply_successors(
        &mut self,
        chain: &[crate::keys::KeySuccessor],
        now: u64,
    ) -> Result<Vec<String>> {
        if chain.is_empty() || chain.len() > crate::keys::MAX_CHAIN {
            bail!("give 1 to {} successor statements", crate::keys::MAX_CHAIN);
        }
        for statement in chain {
            statement.verify(now)?;
        }
        if chain.windows(2).any(|pair| pair[0].new != pair[1].old) {
            bail!("each successor statement must follow from the one before");
        }
        if let Some(statement) = chain.iter().find(|s| self.ignored.contains(&s.new)) {
            bail!("the new key {} is ignored here", statement.new.fmt_short());
        }
        let newest = chain[chain.len() - 1].new;
        let mut known = self.peers.iter().any(|p| p.id == newest);
        let mut moved = Vec::new();
        for statement in chain {
            let (old, new) = (statement.old, statement.new);
            let Some(index) = self.peers.iter().position(|p| p.id == old) else {
                known |= self
                    .retiring
                    .get(&old.to_string())
                    .is_some_and(|r| r.successor == new);
                continue;
            };
            known = true;
            let mut peer = self.peers.remove(index);
            let (old_key, new_key) = (old.to_string(), new.to_string());
            let scope = self.control_scopes.remove(&old_key);
            let recovery = self.recovery.remove(&old_key);
            let other_person = self.others.remove(&old);
            let proven = self.proven.remove(&old_key);
            let hold = self.held.remove(&old_key);
            let moved_own = self.own_marks.own_moved.remove(&old);
            let readings = self.machine_readings.remove(&old);
            let carry = !self.follow_ups_without_turns.remove(&old);
            let wake = self.devbox_wake.remove(&old);
            if let Some(entry) = self.peers.iter().find(|p| p.id == new) {
                // The new key's own entry stays as its owner set it.
                moved.push(entry.name.clone());
            } else {
                moved.push(peer.name.clone());
                peer.id = new;
                self.peers.push(peer);
                self.peers.sort_by(|a, b| a.name.cmp(&b.name));
                match scope {
                    Some(scope) => self.control_scopes.insert(new_key.clone(), scope),
                    None => self.control_scopes.remove(&new_key),
                };
                match recovery {
                    Some(recovery) => self.recovery.insert(new_key.clone(), recovery),
                    None => self.recovery.remove(&new_key),
                };
                self.set_other_person(new, other_person);
                // The old key signed for the new one: the account it proved goes with it, as
                // its entry's mark of the owner's own does (see `TrustStore::owns`), and so
                // does a hold, so the new key gets its grants back only once it proves it.
                match proven {
                    Some(proven) => self.proven.insert(new_key.clone(), proven),
                    None => self.proven.remove(&new_key),
                };
                match hold {
                    Some(hold) => self.held.insert(new_key.clone(), hold),
                    None => self.held.remove(&new_key),
                };
                if moved_own {
                    self.own_marks.own_moved.insert(new);
                } else {
                    self.own_marks.own_moved.remove(&new);
                }
                self.set_machine_readings(new, readings);
                self.set_follow_ups_carry_turns(new, carry);
                self.set_devbox_wake(new, wake);
            }
            for retiring in self.retiring.values_mut() {
                if retiring.successor == old {
                    retiring.successor = new;
                }
            }
            self.retiring.remove(&new_key);
            self.retiring.insert(
                old_key,
                Retiring {
                    successor: new,
                    until: statement.grace_until,
                },
            );
        }
        if !known {
            bail!("none of these keys is on this allowlist");
        }
        self.retiring.retain(|_, r| r.until > now);
        Ok(moved)
    }

    /// Drops every key whose recovery key signed `revocation`, at `now` (Unix seconds), with
    /// the old keys that still work as them: they're refused from then on, without notices.
    pub fn apply_revocation(
        &mut self,
        revocation: &crate::keys::Revocation,
        now: u64,
    ) -> Result<Dropped> {
        revocation.verify(now)?;
        let revoked: Vec<EndpointId> = self
            .recovery
            .iter()
            .filter(|(_, recovery)| **recovery == revocation.recovery)
            .filter_map(|(id, _)| id.parse().ok())
            .collect();
        if revoked.is_empty() {
            bail!("no key on this allowlist has that recovery key");
        }
        let mut dropped = Dropped::default();
        for id in revoked {
            if let Some(peer) = self.peers.iter().find(|p| p.id == id) {
                dropped.names.push(peer.name.clone());
            }
            dropped.ids.extend(self.retiring_for(&id));
            dropped.ids.push(id);
            self.ignore(id);
        }
        Ok(dropped)
    }

    /// What `id`'s control grant covers, if it may control this agent at all.
    pub fn control_scope(&self, id: &EndpointId) -> ControlScope {
        // An old key that works as its successor has the successor's grant.
        let id = self.get(id).map_or(*id, |p| p.id);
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

    /// The GitHub account `id` proved it signs in with, if any (#1204): its
    /// [`Self::proven_account`], also while it is held.
    pub fn proven_github(&self, id: &EndpointId) -> Option<ProvenGithub> {
        self.proven_account(id).map(|proven| ProvenGithub {
            login: proven.login.clone(),
            host: proven.host.clone(),
        })
    }

    pub fn get_by_name(&self, name: &str) -> Option<&TrustedPeer> {
        self.peers.iter().find(|p| p.name == name)
    }

    /// The peers `names` stand for where their case doesn't count, as in a review offer
    /// ([`crate::pulls::peer_review::ReviewOffer::allows`]): each once, as it is named here. A
    /// name without one stays as it is given.
    pub fn named_in_any_case(&self, names: &[String]) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for name in names.iter().map(|name| name.trim()) {
            let listed = (self.peers.iter())
                .map(|peer| peer.name.as_str())
                .filter(|listed| listed.eq_ignore_ascii_case(name));
            let mut listed: Vec<&str> = listed.collect();
            if listed.is_empty() {
                listed.push(name);
            }
            for name in listed {
                if !found.iter().any(|known| known == name) {
                    found.push(name.to_owned());
                }
            }
        }
        found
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

    /// Whether the entry `allow` would replace (same id or name) is another person's peer,
    /// so re-allowing a peer without saying keeps it.
    pub fn other_person_of(&self, id: &EndpointId, name: &str) -> bool {
        self.replaced(id, name)
            .is_some_and(|p| self.others.contains(&p.id))
    }

    /// Whether the entry `allow` would replace (same id or name) gets this machine's
    /// readings as another person's peer, so re-allowing it without saying keeps the choice.
    pub fn machine_readings_of(&self, id: &EndpointId, name: &str) -> bool {
        self.replaced(id, name)
            .is_some_and(|p| self.machine_readings.contains(&p.id))
    }

    /// Whether the owner's chat follow-ups to the entry `allow` would replace (same id or name)
    /// carry its turns, so re-allowing it without saying keeps the choice; a new entry's do.
    pub fn follow_ups_carry_turns_of(&self, id: &EndpointId, name: &str) -> bool {
        self.replaced(id, name)
            .is_none_or(|p| !self.follow_ups_without_turns.contains(&p.id))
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
        // Allowing a key a successor statement replaced takes it back as a peer of its own.
        self.retiring.remove(&peer.id.to_string());
        self.peers
            .retain(|p| p.id != peer.id && p.name != peer.name);
        self.peers.push(peer);
        self.peers.sort_by(|a, b| a.name.cmp(&b.name));
        self.prune();
    }

    /// Takes peer `id`'s entry as `saved` has it, which another process saved (`proofkin peers
    /// allow` while an agent runs, #2205): its grants and hourly limit, its hold, whether it
    /// is another person's and gets this machine's readings, what its control grant covers and
    /// whether this agent may start its Dev Box. An entry of another peer with its
    /// name goes, as [`Self::allow`] replaces it. Gives its name; none when `saved` doesn't
    /// have it.
    pub fn take_saved(&mut self, saved: &TrustStore, id: &EndpointId) -> Option<String> {
        let entry = saved.peers.iter().find(|p| &p.id == id)?.clone();
        let name = entry.name.clone();
        let key = id.to_string();
        match saved.held.get(&key) {
            Some(hold) => self.held.insert(key.clone(), hold.clone()),
            None => self.held.remove(&key),
        };
        self.ignored.remove(id);
        self.retiring.remove(&key);
        self.set_other_person(*id, saved.others.contains(id));
        self.set_machine_readings(*id, saved.machine_readings.contains(id));
        self.set_follow_ups_carry_turns(*id, saved.follow_ups_carry_turns(id));
        self.set_control_scope(id, saved.control_scope(id));
        self.set_devbox_wake(*id, saved.devbox_wake.contains(id));
        self.peers.retain(|p| &p.id != id && p.name != name);
        self.peers.push(entry);
        self.peers.sort_by(|a, b| a.name.cmp(&b.name));
        self.prune();
        Some(name)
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

    /// Refuses a key without notices, taking back any allowlist entry for that key, and the
    /// old keys that worked as it.
    pub fn ignore(&mut self, id: EndpointId) {
        for old in self.retiring_for(&id) {
            self.retiring.remove(&old.to_string());
            self.ignored.insert(old);
        }
        self.peers.retain(|p| p.id != id);
        self.forget(&id);
        self.ignored.insert(id);
        self.prune();
    }

    /// Forgets what this allowlist keeps about `id` beside its entry.
    fn forget(&mut self, id: &EndpointId) {
        let key = id.to_string();
        self.control_scopes.remove(&key);
        self.recovery.remove(&key);
        self.os.remove(&key);
        self.devices.remove(&key);
        self.retiring.remove(&key);
        self.retiring.retain(|_, r| &r.successor != id);
        self.others.remove(id);
        self.own_marks.own_moved.remove(id);
        self.machine_readings.remove(id);
        self.follow_ups_without_turns.remove(id);
        self.devbox_wake.remove(id);
    }

    /// Removes the peer with this name or id; returns whether one was removed.
    pub fn remove(&mut self, name_or_id: &str) -> bool {
        let id = EndpointId::from_str(name_or_id).ok();
        let before = self.peers.len();
        let mut removed = Vec::new();
        self.peers.retain(|p| {
            let keep = p.name != name_or_id && Some(p.id) != id;
            if !keep {
                removed.push(p.id);
            }
            keep
        });
        for id in removed {
            self.forget(&id);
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

    /// Whether peer `id` is the owner's own, not another person's (#1325): the one rule
    /// linked repositories' folders, MCP servers, Microsoft 365, automatic approvals and plan
    /// recipients all go by. A key a successor statement replaced counts as its successor
    /// while it works as it (see [`Self::get`]). See [`Self::owns_entry`].
    pub fn owns(&self, own: &Own, id: &EndpointId) -> bool {
        let (id, marked) = self.get(id).map_or((*id, false), |p| (p.id, p.own));
        self.is_own(own, &id, marked, self.is_other_person(&id))
    }

    /// [`Self::owns`] for `peer`, an entry this allowlist has or is about to have, marked as
    /// another person's or not (`other_person`) as the change leaves it.
    pub fn owns_entry(&self, own: &Own, peer: &TrustedPeer, other_person: bool) -> bool {
        self.is_own(own, &peer.id, peer.own, other_person)
    }

    /// The rule [`Self::owns`] tells: a peer marked as another person's (#1211) never is the
    /// owner's own; any other is when it is one of `own`'s peers (the owner's digital workers
    /// and, for a digital worker, its owner's agent), when its entry is marked as the owner's
    /// own (`marked`), or when it proved one of the owner's GitHub accounts (#1204). A typed
    /// GitHub login ([`TrustedPeer::github`]) plays no part.
    fn is_own(&self, own: &Own, id: &EndpointId, marked: bool, other_person: bool) -> bool {
        !other_person && (marked || own.peers.contains(id) || self.proved_own_account(own, id))
    }

    /// Whether `id` proved one of the owner's GitHub accounts (#1204), as it proved it to this
    /// agent ([`Self::proven_account`]): the account `own`'s profile signs in with, or one
    /// listed with `proofkin peers mine` ([`Self::own_accounts`]). Not while it is held until
    /// it proves its account again. It decides nothing alone (see [`Self::owns`]).
    pub fn proved_own_account(&self, own: &Own, id: &EndpointId) -> bool {
        if self.is_held(id) {
            return false;
        }
        let Some(proven) = self.proven_account(id).map(ProvenAccount::account) else {
            return false;
        };
        own.account
            .iter()
            .any(|account| proven.is(&account.host, &account.login))
            || self
                .own_accounts
                .iter()
                .any(|account| proven.is(&account.host, &account.login))
    }

    /// Who is behind peer `id` when it isn't the owner's own (see [`Self::owns`]): the GitHub
    /// login typed for it, which is only shown, or empty when none is. None: the owner's own.
    pub fn other_person(&self, own: &Own, id: &EndpointId) -> Option<String> {
        if self.owns(own, id) {
            return None;
        }
        Some(
            self.get(id)
                .and_then(TrustedPeer::typed_login)
                .unwrap_or_default()
                .to_owned(),
        )
    }

    /// How an owner-facing sentence names peer `id` when it isn't the owner's own (see
    /// [`TrustedPeer::label`]). None: the owner's own.
    pub fn other_person_label(&self, own: &Own, id: &EndpointId) -> Option<String> {
        if self.owns(own, id) {
            return None;
        }
        Some(
            self.get(id)
                .map_or_else(|| id.fmt_short().to_string(), TrustedPeer::label),
        )
    }

    /// Once, for an allowlist saved before a typed GitHub login stopped making a peer the
    /// owner's own (#1325): marks as the owner's own each peer whose typed login is
    /// `own_login` (regardless of case or a leading `@`), unless it is marked so already or
    /// as another person's (#1211), so nothing that worked stops. Records that it ran, even
    /// when it marked none: a login typed later marks no peer. Returns the names of the peers
    /// it marked, with those [`Self::load`] marked as v0.55.1's `proofkin join` recorded
    /// them, sorted.
    pub fn upgrade_own_marks(&mut self, own_login: Option<&str>) -> Vec<String> {
        let mut marked = std::mem::take(&mut self.own_marks.own_moved);
        if self.own_marks.own_marks_migrated != Some(true) {
            self.own_marks.own_marks_migrated = Some(true);
            let own_login = own_login.map(bare_login).filter(|login| !login.is_empty());
            if let Some(own_login) = own_login {
                for peer in &mut self.peers {
                    if peer.own || self.others.contains(&peer.id) {
                        continue;
                    }
                    if peer
                        .typed_login()
                        .is_some_and(|typed| typed.eq_ignore_ascii_case(own_login))
                    {
                        peer.own = true;
                        marked.insert(peer.id);
                    }
                }
            }
        }
        let mut names: Vec<String> = self
            .peers
            .iter()
            .filter(|p| p.own && marked.contains(&p.id) && !self.others.contains(&p.id))
            .map(|p| p.name.clone())
            .collect();
        names.sort();
        names
    }

    /// Whether [`Self::upgrade_own_marks`] has anything to do.
    fn own_marks_pending(&self) -> bool {
        self.own_marks.own_marks_migrated != Some(true) || !self.own_marks.own_moved.is_empty()
    }
}

/// Runs the one-time migration of the marks of the owner's own (see
/// [`TrustStore::upgrade_own_marks`]) with `profile`'s GitHub login, and saves it. The
/// returned peers can be applied to a running agent, and the text is one feed/terminal item
/// naming every peer it marked.
pub fn upgrade_profile_own_marks(
    profile: &crate::profile::Profile,
) -> Result<Option<(String, Vec<TrustedPeer>)>> {
    if !profile.trust_path().exists() || !profile.trust()?.own_marks_pending() {
        return Ok(None);
    }
    let own_login = profile.github_user();
    let (names, trust) =
        profile.update_trust(|trust| Ok(trust.upgrade_own_marks(own_login.as_deref())))?;
    if names.is_empty() {
        return Ok(None);
    }
    let peers = names
        .iter()
        .filter_map(|name| trust.get_by_name(name).cloned())
        .collect();
    Ok(Some((own_marks_text(&names, &profile.name), peers)))
}

/// The feed item that names the peers [`TrustStore::upgrade_own_marks`] marked as the
/// owner's own in profile `profile`, and how to take that back.
fn own_marks_text(names: &[String], profile: &str) -> String {
    format!(
        "A GitHub login typed for a peer no longer makes it your own: only peers marked as your \
         own, your digital workers and peers that proved one of your GitHub accounts are. These \
         peers had your login typed for them, or were your boss as proofkin join recorded it, \
         and are now marked as your own: {}. If one is another person's, take that back: \
         proofkin peers own NAME off --profile {profile} (in the web UI: its Change…)",
        names.join(", ")
    )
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

    /// The allowlist keeps the operating system each peer's hello last told (#1781): only an
    /// allowlisted peer's, in lower case, and a name that isn't one is left out; it goes with
    /// the peer's entry.
    #[test]
    fn the_allowlist_keeps_the_operating_system_a_peer_last_told_until_it_leaves() {
        let mut store = TrustStore::default();
        let alpha = peer("alpha");
        let id = alpha.id;
        assert!(!store.remember_os(&id, "linux"), "not allowlisted");
        store.peers.push(alpha);
        assert!(store.remember_os(&id, "Windows"));
        assert!(!store.remember_os(&id, "windows"), "unchanged");
        for odd in ["", "win dows", "a/b", &"x".repeat(33)] {
            assert!(!store.remember_os(&id, odd), "{odd:?}");
        }
        assert_eq!(store.os_of("alpha"), Some("windows"));
        assert!(store.remember_os(&id, "linux"));
        assert_eq!(store.os_of("alpha"), Some("linux"));
        assert!(store.remove("alpha"));
        assert!(store.os.is_empty());
    }

    /// The allowlist keeps what each peer's hello last told of its machine (#2311, #886): only an
    /// allowlisted peer's, in place of what it told before. A hello that tells nothing, as an
    /// older peer's, leaves it unknown with no Dev Box, as does one whose facts tell nothing (a
    /// management this release doesn't know, Dev Box names that aren't ones); it goes with the
    /// peer's entry.
    #[test]
    fn the_allowlist_keeps_what_a_peer_last_told_of_its_machine_until_it_leaves() {
        use crate::device::{DevBox, DevBoxFact, DeviceFact, Facts, Management, Source};
        let mut store = TrustStore::default();
        let alpha = peer("alpha");
        let id = alpha.id;
        let devbox = DevBox::new("contoso-dc", "proofkin", "alpha-box-1").unwrap();
        let told = Facts {
            device: Some(DeviceFact {
                management: Management::Managed,
                source: Source::Found,
            }),
            devbox: Some(DevBoxFact {
                devbox: devbox.clone(),
                source: Source::Set,
            }),
        };
        assert!(!store.remember_device(&id, told.clone()), "not allowlisted");
        store.peers.push(alpha);
        assert!(store.remember_device(&id, told.clone()));
        assert!(!store.remember_device(&id, told.clone()), "unchanged");
        assert_eq!(store.device_facts("alpha"), Some(&told));
        assert_eq!(store.management_of("alpha"), Management::Managed);
        assert_eq!(store.devbox_of("alpha"), Some(&devbox));

        let odd = Facts {
            device: Some(DeviceFact {
                management: Management::Unknown,
                source: Source::Found,
            }),
            devbox: Some(DevBoxFact {
                devbox: DevBox {
                    name: "[box](https://example.com) @alice".into(),
                    ..devbox.clone()
                },
                source: Source::Set,
            }),
        };
        assert!(store.remember_device(&id, odd));
        assert_eq!(store.device_facts("alpha"), None);
        assert_eq!(store.management_of("alpha"), Management::Unknown);
        assert!(store.remember_device(&id, told.clone()));
        assert!(
            store.remember_device(&id, Facts::default()),
            "an older hello"
        );
        assert_eq!(store.device_facts("alpha"), None);
        assert!(!store.remember_device(&id, Facts::default()), "unchanged");
        assert!(store.remember_device(&id, told));
        assert!(store.remove("alpha"));
        assert!(store.devices.is_empty());
    }

    #[test]
    fn a_microsoft_365_grant_to_another_persons_peer_says_whose_account_gets_what() {
        let grant = M365Grant::from_labels(["General", "Public"], true).unwrap();
        let store = TrustStore::default();
        let own = Own::default();
        // As the CLI and web UI ask: each entry is the owner's own as the one rule says.
        let as_you = |peer: &TrustedPeer, before: Option<&TrustedPeer>| {
            peer.m365_as_you(
                store.owns_entry(&own, peer, false),
                before.map(|b| (b, store.owns_entry(&own, b, false))),
            )
        };
        let mut laptop = peer("laptop");
        laptop.m365 = Some(grant.clone());
        let no_account = "laptop can receive your Microsoft 365 content labeled General, Public, and use \
             Work IQ as you";
        assert_eq!(
            as_you(&laptop, None).as_deref(),
            Some(no_account),
            "a missing account is not the owner's own"
        );
        laptop.own = true;
        assert_eq!(as_you(&laptop, None), None);
        laptop.own = false;
        // A typed login, even the owner's, isn't checked: it makes no peer the owner's own.
        laptop.github = Some("Alice".into());
        assert_eq!(
            as_you(&laptop, None).as_deref(),
            Some(
                "laptop (Alice) can receive your Microsoft 365 content labeled General, Public, \
                 and use Work IQ as you"
            )
        );

        let mut bob = peer("bob-laptop");
        bob.github = Some("bob".into());
        assert_eq!(as_you(&bob, None), None, "no grant");
        bob.m365 = Some(grant.clone());
        let said = "bob-laptop (bob) can receive your Microsoft 365 content labeled General, \
                    Public, and use Work IQ as you";
        assert_eq!(as_you(&bob, None).as_deref(), Some(said));
        // The same grant again isn't asked again; other labels, or a new person, are.
        assert_eq!(as_you(&bob, Some(&bob.clone())), None);
        let mut narrower = bob.clone();
        narrower.m365 = Some(M365Grant::from_labels(["General"], false).unwrap());
        assert_eq!(
            as_you(&narrower, Some(&bob)).as_deref(),
            Some("bob-laptop (bob) can receive your Microsoft 365 content labeled General")
        );
        let mut before = bob.clone();
        before.github = None;
        assert_eq!(as_you(&bob, Some(&before)).as_deref(), Some(said));
        // A peer that was the owner's own, and isn't any more, is asked about.
        let mut was_own = bob.clone();
        was_own.own = true;
        assert_eq!(as_you(&bob, Some(&was_own)).as_deref(), Some(said));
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

    /// Issue #1325: an allowlist v0.55.2 saved counts peers typed with the owner's login, and
    /// the boss v0.55.1's `proofkin join` recorded in a list of its own, as the owner's own.
    /// Once, on upgrade, those get the one mark, unless marked as another person's, and the
    /// feed names them; the list is gone once saved, and a login typed later marks no peer.
    #[test]
    fn the_one_time_migration_marks_typed_owner_logins_and_joined_bosses_as_own_and_names_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let typed = TrustedPeer {
            github: Some(" @Alice ".into()),
            ..peer("desk")
        };
        let carols = TrustedPeer {
            github: Some("alice".into()),
            ..peer("carols")
        };
        let bob = TrustedPeer {
            github: Some("bob".into()),
            ..peer("bob")
        };
        let (boss, stranger, marked) = (peer("boss"), peer("stranger"), peer("laptop"));
        let marked = TrustedPeer {
            own: true,
            github: Some("alice".into()),
            ..marked
        };
        // As v0.55.2 saved it: no record of this migration, the joined boss in `own`, and
        // carols typed with the owner's login but marked as another person's.
        let mut saved = serde_json::to_value(TrustStore {
            peers: vec![
                typed.clone(),
                carols.clone(),
                bob.clone(),
                boss.clone(),
                stranger.clone(),
                marked.clone(),
            ],
            others: BTreeSet::from([carols.id, stranger.id]),
            ..Default::default()
        })
        .unwrap();
        let fields = saved.as_object_mut().unwrap();
        assert_eq!(fields.remove("own_marks_migrated"), Some(true.into()));
        fields.insert("own".into(), serde_json::json!([boss.id, stranger.id]));
        std::fs::write(&path, saved.to_string()).unwrap();

        // Loading it moves the joined boss to the one mark, but not a peer marked as
        // another person's.
        let mut store = TrustStore::load(&path).unwrap();
        assert!(store.get(&boss.id).unwrap().own);
        assert!(!store.get(&stranger.id).unwrap().own);
        assert!(!store.get(&typed.id).unwrap().own);
        assert_eq!(
            store.upgrade_own_marks(Some("ALICE")),
            ["boss", "desk"],
            "only the peers it marked, not one marked before"
        );
        for (p, own) in [
            (&typed, true),
            (&boss, true),
            (&marked, true),
            (&carols, false),
            (&bob, false),
            (&stranger, false),
        ] {
            assert_eq!(store.get(&p.id).unwrap().own, own, "{}", p.name);
        }
        store.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let file: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(file.get("own"), None, "the list of v0.55.1 is gone");
        assert_eq!(file["own_marks_migrated"], true);

        // Once: a login typed later marks no peer, and a store that never needed it neither.
        let mut store = TrustStore::load(&path).unwrap();
        let later = TrustedPeer {
            github: Some("alice".into()),
            ..peer("later")
        };
        store.allow(later.clone());
        assert!(store.upgrade_own_marks(Some("alice")).is_empty());
        assert!(!store.get(&later.id).unwrap().own);
        let mut new = TrustStore::default();
        new.allow(later.clone());
        assert!(new.upgrade_own_marks(Some("alice")).is_empty());
        assert!(!new.get(&later.id).unwrap().own);

        // The feed item names them and says how to take one back.
        let text = own_marks_text(&["boss".into(), "desk".into()], "work");
        assert!(
            text.starts_with("A GitHub login typed for a peer no longer makes it your own")
                && text.contains("are now marked as your own: boss, desk.")
                && text.contains("proofkin peers own NAME off --profile work"),
            "{text}"
        );
    }

    /// Issue #1325: the profile's migration runs once, saves the marks and returns the feed
    /// item with the entries a running agent applies; then it has nothing to say.
    #[test]
    fn the_profiles_own_marks_migration_runs_once_and_returns_the_feed_item() {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = crate::profile::Profile::open_in(dir.path(), "alice").unwrap();
        std::fs::create_dir_all(&profile.dir).unwrap();
        profile.config.github = Some(crate::profile::GithubAuth::Gh {
            user: "alice".into(),
            host: "github.com".into(),
        });
        profile.save().unwrap();
        let desk = TrustedPeer {
            github: Some("alice".into()),
            ..peer("desk")
        };
        let mut saved = serde_json::to_value(TrustStore {
            peers: vec![desk.clone(), peer("bob")],
            ..Default::default()
        })
        .unwrap();
        saved.as_object_mut().unwrap().remove("own_marks_migrated");
        std::fs::write(profile.trust_path(), saved.to_string()).unwrap();

        let (text, peers) = upgrade_profile_own_marks(&profile).unwrap().unwrap();
        assert!(text.contains("are now marked as your own: desk."), "{text}");
        assert!(text.contains("--profile alice"), "{text}");
        assert_eq!(peers.len(), 1);
        assert!(peers[0].own && peers[0].id == desk.id);
        assert!(profile.trust().unwrap().get(&desk.id).unwrap().own);
        assert_eq!(upgrade_profile_own_marks(&profile).unwrap(), None);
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

    /// Issue #4770: `proofkin share reviews` takes a peer's name in any case and asks that peer
    /// whether it uses the reviews, once however often it is named.
    #[test]
    fn peers_are_found_by_name_in_any_case_and_each_once() {
        let mut store = TrustStore::default();
        for name in ["boss", "Ada"] {
            store.allow(peer(name));
        }
        let named = ["Boss", " ada", "boss", "carol"].map(str::to_owned);
        assert_eq!(store.named_in_any_case(&named), ["boss", "Ada", "carol"]);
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
        // The profile signs in as alice too: a typed login still proves nothing.
        let own = Own {
            account: Some(ProvenGithub {
                login: "alice".into(),
                host: "github.com".into(),
            }),
            peers: Vec::new(),
        };
        // A personal and an enterprise account.
        store.own_accounts = vec![account("alice"), account("ACME.ghe.com/alice_acme")];
        assert_eq!(store.own_accounts[1].host, "acme.ghe.com");
        // GitHub may spell a login in another case.
        assert!(store.prove(&laptop.id, &account("Alice"), 1));
        assert!(store.prove(&desktop.id, &account("acme.ghe.com/Alice_ACME"), 1));
        assert!(store.owns(&own, &laptop.id));
        assert!(store.owns(&own, &desktop.id));
        // The same login at another host is someone else's; a typed account proves nothing.
        store.prove(&carol.id, &account("acme.ghe.com/alice"), 1);
        assert!(!store.owns(&own, &carol.id));
        assert!(!store.owns(&own, &typed.id));
        assert_eq!(
            store.other_person(&own, &typed.id).as_deref(),
            Some("alice")
        );
        // A key that isn't allowlisted proves nothing.
        let stranger = peer("stranger");
        assert!(!store.prove(&stranger.id, &account("alice"), 1));
        assert!(!store.owns(&own, &stranger.id));
        // A held peer isn't the owner's own until it proves its account again.
        assert!(store.hold(&laptop.id, "GitHub reports alice suspended", 2));
        assert!(!store.owns(&own, &laptop.id));
        assert!(store.release(&laptop.id));
        assert!(store.owns(&own, &laptop.id));
        // Marked as another person's (#1211), it isn't, whatever it proved.
        store.set_other_person(laptop.id, true);
        assert!(store.proved_own_account(&own, &laptop.id));
        assert!(!store.owns(&own, &laptop.id));
        assert_eq!(store.other_person(&own, &laptop.id).as_deref(), Some(""));
        store.set_other_person(laptop.id, false);
        // Proving the same account again isn't news; another one is.
        assert!(!store.prove(&laptop.id, &account("alice"), 3));
        assert!(store.prove(&laptop.id, &account("bob"), 4));
        assert!(!store.owns(&own, &laptop.id));
    }

    /// The account the owner's profile signs in with is one of the owner's GitHub accounts
    /// (#1325): a peer that proved it to this agent (#1204) is the owner's own with no account
    /// listed by `proofkin peers mine`, unless it is held until it proves it again.
    #[test]
    fn a_peer_that_proved_the_profiles_own_account_is_the_owners_own() {
        let (laptop, carol) = (peer("laptop"), peer("carol"));
        let mut store = TrustStore::default();
        store.allow(laptop.clone());
        store.allow(carol.clone());
        let own = Own {
            account: Some(ProvenGithub {
                login: "alice".into(),
                host: "github.com".into(),
            }),
            peers: Vec::new(),
        };
        assert!(store.own_accounts.is_empty());
        assert!(!store.owns(&own, &laptop.id), "it proved nothing yet");
        // GitHub may spell a login in another case; the same login at another host is
        // someone else's.
        assert!(store.prove(&laptop.id, &account("Alice"), 1));
        assert!(store.prove(&carol.id, &account("acme.ghe.com/alice"), 1));
        assert!(store.owns(&own, &laptop.id));
        assert_eq!(store.other_person(&own, &laptop.id), None);
        assert!(!store.owns(&own, &carol.id));
        // Held, it isn't, until it proves its account again.
        assert!(store.hold(&laptop.id, "GitHub reports alice suspended", 2));
        assert!(!store.owns(&own, &laptop.id));
        assert!(store.release(&laptop.id));
        assert!(store.owns(&own, &laptop.id));
        // A profile that signs in to no GitHub account has no such account to prove.
        assert!(!store.owns(&Own::default(), &laptop.id));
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

    /// #2622: each change of what an allowlisted peer may do is kept in the settings history,
    /// with who made it and from where; a hold, which takes its grants only until it proves
    /// its account again, isn't a change of them. Its settings before a change can be set back,
    /// held or not, and a held peer gets them once it is released.
    #[test]
    fn a_peers_settings_change_is_kept_and_its_earlier_settings_set_back() {
        use crate::settings_history::{By, History, Origin, Via};
        use serde_json::{Value, json};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let carol = peer("carol");
        let id = carol.id;
        TrustStore::update_from(&path, &Origin::cli(), |t| {
            t.allow(carol.clone());
            Ok(t.prove(&id, &account("carol-gh"), 1))
        })
        .unwrap();
        let delegating = TrustedPeer {
            can_delegate: true,
            shares: vec!["data".into()],
            ..carol.clone()
        };
        TrustStore::update_from(&path, &Origin::peer("bob"), |t| {
            t.allow(delegating.clone());
            t.set_other_person(id, true);
            Ok(())
        })
        .unwrap();
        TrustStore::update(&path, |t| {
            Ok(t.hold(&id, "GitHub no longer finds carol", 5))
        })
        .unwrap();
        let setting = format!("{PEER_SETTING}{id}");
        let history = History::load(&History::path(dir.path())).unwrap();
        let changes = history.changes(&setting);
        assert_eq!(changes.len(), 2, "the hold changes nothing it may do");
        assert_eq!((&changes[0].by, changes[0].via), (&By::Owner, Via::Cli));
        assert_eq!(changes[0].before, Value::Null);
        assert_eq!(changes[0].after["name"], "carol");
        let bob = By::Peer { name: "bob".into() };
        assert_eq!((&changes[1].by, changes[1].via), (&bob, Via::Peer));
        assert_eq!(
            (
                &changes[1].after["can_delegate"],
                &changes[1].after["other_person"]
            ),
            (&json!(true), &json!(true))
        );
        let saved = TrustStore::load(&path).unwrap();
        let current = serde_json::to_value(saved.peer_settings(&id).unwrap()).unwrap();
        assert_eq!(
            current, changes[1].after,
            "a held peer's are those it gets back"
        );

        let before: PeerSettings = serde_json::from_value(changes[1].before.clone()).unwrap();
        let back = Origin::web_ui().restoring(changes[1].id);
        let (_, saved) =
            TrustStore::update_from(&path, &back, |t| t.set_peer_settings(&id, &before)).unwrap();
        assert!(saved.is_held(&id));
        assert!(!saved.is_other_person(&id));
        let history = History::load(&History::path(dir.path())).unwrap();
        let restored = &history.changes(&setting)[2];
        assert_eq!(restored.restores, Some(changes[1].id));
        assert_eq!(restored.after, changes[1].before);
        let (_, saved) = TrustStore::update(&path, |t| Ok(t.release(&id))).unwrap();
        assert_eq!(saved.get(&id).unwrap(), &carol);

        // Its earlier name, which another peer took since, isn't set back: the allowlist
        // would hold two entries of one name.
        let renamed = TrustedPeer {
            name: "cara".into(),
            ..carol.clone()
        };
        TrustStore::update(&path, |t| {
            t.allow(renamed.clone());
            Ok(())
        })
        .unwrap();
        TrustStore::update(&path, |t| {
            t.allow(peer("carol"));
            Ok(())
        })
        .unwrap();
        let history = History::load(&History::path(dir.path())).unwrap();
        let rename = history.changes(&setting).last().unwrap();
        let before: PeerSettings = serde_json::from_value(rename.before.clone()).unwrap();
        assert_eq!(before.name, "carol");
        let refused = TrustStore::update(&path, |t| t.set_peer_settings(&id, &before));
        let error = refused.unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<crate::settings_history::NotRestorable>(),
                Some(crate::settings_history::NotRestorable::Refused(why)) if why.contains("named carol")
            ),
            "{error:#}"
        );
        let saved = TrustStore::load(&path).unwrap();
        assert_eq!(saved.get(&id).unwrap().name, "cara");
        assert_eq!(saved.peers.iter().filter(|p| p.name == "carol").count(), 1);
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

    /// #2205: one of the owner's own peers (`peers allow --own`) delegates up to 60 tasks an
    /// hour by default; another person's keeps 5 and an unmarked one 20. An allowlist saved
    /// before raises its own peers that had the old default, once, and keeps a limit of their
    /// own and other peers' limits.
    #[test]
    fn own_peers_get_sixty_tasks_an_hour_by_default_and_a_chosen_limit_stays() {
        assert_eq!(DefaultGrant::for_entry(false, true).tasks_per_hour, 60);
        assert_eq!(DefaultGrant::for_entry(true, true).tasks_per_hour, 5);
        assert_eq!(DefaultGrant::for_entry(true, false).tasks_per_hour, 5);
        assert_eq!(DefaultGrant::for_entry(false, false).tasks_per_hour, 20);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let entry = |name: &str, own: bool, tasks_per_hour: u32| TrustedPeer {
            own,
            tasks_per_hour,
            ..peer(name)
        };
        let mut store = TrustStore::default();
        for p in [
            entry("office", true, DEFAULT_TASKS_PER_HOUR),
            entry("laptop", true, 7),
            entry("shared", false, DEFAULT_TASKS_PER_HOUR),
            entry("marked", true, DEFAULT_TASKS_PER_HOUR),
        ] {
            store.allow(p);
        }
        let marked = store.get_by_name("marked").unwrap().id;
        store.set_other_person(marked, true);
        let mut legacy = serde_json::to_value(&store).unwrap();
        legacy.as_object_mut().unwrap().remove("own_limits_raised");
        std::fs::write(&path, legacy.to_string()).unwrap();
        let limits = |store: &TrustStore| -> Vec<(String, u32)> {
            store
                .peers
                .iter()
                .map(|p| (p.name.clone(), p.tasks_per_hour))
                .collect()
        };
        let raised = TrustStore::load(&path).unwrap();
        assert_eq!(
            limits(&raised),
            [
                ("laptop".to_owned(), 7),
                ("marked".to_owned(), 20),
                ("office".to_owned(), 60),
                ("shared".to_owned(), 20),
            ]
        );
        assert_eq!(raised.own_limits_raised, Some(true));

        // Once saved, a limit of 20 chosen afterwards stays.
        TrustStore::update(&path, |trust| {
            trust
                .peers
                .iter_mut()
                .find(|p| p.name == "office")
                .unwrap()
                .tasks_per_hour = 20;
            Ok(())
        })
        .unwrap();
        let office = TrustStore::load(&path).unwrap();
        assert_eq!(office.get_by_name("office").unwrap().tasks_per_hour, 20);
        // A new allowlist is raised already.
        assert_eq!(TrustStore::default().own_limits_raised, Some(true));
    }

    #[test]
    fn a_new_entry_for_another_persons_peer_gets_least_privilege_defaults() {
        // Another person's peer: workspace-write, no upgrades or control, fewer tasks.
        let other = DefaultGrant::for_peer(true);
        assert_eq!(other.access, Access::WorkspaceWrite);
        assert!(!other.can_upgrade && !other.can_control);
        assert!(other.tasks_per_hour < DEFAULT_TASKS_PER_HOUR);
        // Full access for it needs the explicit choice that allows shell commands.
        assert!(needs_shell_consent(Access::Full, true));
        assert!(!needs_shell_consent(Access::WorkspaceWrite, true));
        assert!(SHELL_CONSENT.contains("shell commands"));
        // The owner's own peer keeps today's defaults, full access included.
        let own = DefaultGrant::for_peer(false);
        assert_eq!(
            own,
            DefaultGrant {
                access: Access::ReadOnly,
                tasks_per_hour: DEFAULT_TASKS_PER_HOUR,
                can_upgrade: false,
                can_control: false,
            }
        );
        assert!(!needs_shell_consent(Access::Full, false));
        // The mark is kept, and goes with the entry.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        let mut store = TrustStore::default();
        let carol = peer("carol");
        store.allow(carol.clone());
        store.set_other_person(carol.id, true);
        store.save(&path).unwrap();
        let mut loaded = TrustStore::load(&path).unwrap();
        assert!(loaded.is_other_person(&carol.id));
        // Re-allowing it under its name, with a new key, keeps the mark unless told otherwise.
        assert!(loaded.other_person_of(&SecretKey::generate().public(), "carol"));
        assert!(!loaded.other_person_of(&SecretKey::generate().public(), "dave"));
        loaded.remove("carol");
        assert!(!loaded.is_other_person(&carol.id));
    }

    #[test]
    fn machine_readings_go_to_own_peers_and_to_another_persons_only_once_opted_in() {
        let mut store = TrustStore::default();
        let (own, carol) = (peer("own"), peer("carol"));
        store.allow(own.clone());
        store.allow(carol.clone());
        store.set_other_person(carol.id, true);
        // The owner's own peer gets them; another person's doesn't, by default.
        assert!(store.shares_machine_readings(&own.id));
        assert!(!store.shares_machine_readings(&carol.id));
        assert_eq!(store.readings_withheld(), BTreeSet::from([carol.id]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        store.save(&path).unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("machine_readings")
        );
        // Opted in, it gets them, and the choice is kept, also when it's allowed again.
        store.set_machine_readings(carol.id, true);
        store.save(&path).unwrap();
        let mut loaded = TrustStore::load(&path).unwrap();
        assert!(loaded.shares_machine_readings(&carol.id));
        assert!(loaded.readings_withheld().is_empty());
        assert!(loaded.machine_readings_of(&SecretKey::generate().public(), "carol"));
        assert!(!loaded.machine_readings_of(&own.id, "own"));
        // Removing the peer forgets the choice.
        loaded.remove("carol");
        assert!(loaded.machine_readings.is_empty());
    }

    #[test]
    fn a_rotated_key_keeps_the_machine_readings_choice() {
        let (old, new) = (SecretKey::generate(), SecretKey::generate());
        let now = crate::runs::unix_now();
        let (mut store, _, statement) = trusting(&old, &new, now);
        assert!(!store.shares_machine_readings(&old.public()));
        store.set_machine_readings(old.public(), true);
        store
            .apply_successors(std::slice::from_ref(&statement), now)
            .unwrap();
        // The choice moved to the new key, and the old key goes as it.
        assert!(store.shares_machine_readings(&new.public()));
        assert!(store.shares_machine_readings(&old.public()));
        assert_eq!(store.machine_readings, BTreeSet::from([new.public()]));
        // Opted out again, both its keys are withheld from.
        store.set_machine_readings(new.public(), false);
        assert!(!store.shares_machine_readings(&old.public()));
        assert_eq!(
            store.readings_withheld(),
            BTreeSet::from([old.public(), new.public()])
        );
    }

    /// #2061: the owner's chat follow-ups to every peer, the owner's own and another person's
    /// alike, may carry the turns of their conversation it answered, until the owner turns that
    /// off for it. The choice is kept, when the peer is allowed again under its name and when its
    /// key rotates, and forgotten when it's removed.
    #[test]
    fn follow_ups_carry_a_peers_turns_until_the_owner_turns_that_off() {
        let mut store = TrustStore::default();
        let (own, carol) = (
            TrustedPeer {
                own: true,
                ..peer("own")
            },
            peer("carol"),
        );
        store.allow(own.clone());
        store.allow(carol.clone());
        store.set_other_person(carol.id, true);
        assert!(store.follow_ups_carry_turns(&own.id));
        assert!(store.follow_ups_carry_turns(&carol.id));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("peers.json");
        store.save(&path).unwrap();
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("follow_ups")
        );

        store.set_follow_ups_carry_turns(carol.id, false);
        store.save(&path).unwrap();
        let mut loaded = TrustStore::load(&path).unwrap();
        assert!(!loaded.follow_ups_carry_turns(&carol.id));
        assert!(loaded.follow_ups_carry_turns(&own.id));
        assert!(!loaded.follow_ups_carry_turns_of(&SecretKey::generate().public(), "carol"));
        assert!(loaded.follow_ups_carry_turns_of(&SecretKey::generate().public(), "dave"));
        loaded.remove("carol");
        assert!(loaded.follow_ups_without_turns.is_empty());

        let (old, new) = (SecretKey::generate(), SecretKey::generate());
        let now = crate::runs::unix_now();
        let (mut store, _, statement) = trusting(&old, &new, now);
        store.set_follow_ups_carry_turns(old.public(), false);
        store
            .apply_successors(std::slice::from_ref(&statement), now)
            .unwrap();
        assert!(!store.follow_ups_carry_turns(&new.public()));
        assert!(
            !store.follow_ups_carry_turns(&old.public()),
            "goes as its successor"
        );
        assert_eq!(
            store.follow_ups_without_turns,
            BTreeSet::from([new.public()])
        );
    }

    /// An allowlist that trusts the boss `old` with grants, a control scope and a recovery
    /// key, and its successor statement to `new`, signed at `now`.
    fn trusting(
        old: &SecretKey,
        new: &SecretKey,
        now: u64,
    ) -> (TrustStore, TrustedPeer, crate::keys::KeySuccessor) {
        let boss = TrustedPeer {
            id: old.public(),
            can_delegate: true,
            can_control: true,
            tasks_per_hour: 7,
            access: Access::WorkspaceWrite,
            shares: vec!["data".into(), "repo".into()],
            github: Some("octocat".into()),
            ..peer("boss")
        };
        let mut store = TrustStore::default();
        store.allow(boss.clone());
        store.allow(peer("carol"));
        let scope = ControlScope {
            availability: true,
            limits: false,
        };
        store.set_control_scope(&boss.id, scope);
        store.set_other_person(boss.id, true);
        assert!(store.prove(&boss.id, &account("octocat"), 1));
        assert!(store.remember_recovery(&boss.id, SecretKey::generate().public()));
        let statement =
            crate::keys::KeySuccessor::sign(old, new.public(), now, crate::keys::DEFAULT_GRACE)
                .unwrap();
        (store, boss, statement)
    }

    #[test]
    fn rotation_moves_trust_and_grants_to_the_new_key() {
        let (old, new) = (SecretKey::generate(), SecretKey::generate());
        let now = 1_700_000_000;
        let (mut store, boss, statement) = trusting(&old, &new, now);
        let scope = store.control_scope(&old.public());
        let recovery = store.recovery[&old.public().to_string()];
        assert_eq!(
            store
                .apply_successors(std::slice::from_ref(&statement), now)
                .unwrap(),
            ["boss"]
        );
        // The new key has the old one's entry: its name, grants, scope, recovery and mark.
        let moved = store.get_at(&new.public(), now).unwrap();
        assert_eq!(
            moved,
            &TrustedPeer {
                id: new.public(),
                ..boss
            }
        );
        assert_eq!(store.control_scope(&new.public()), scope);
        assert_eq!(store.recovery[&new.public().to_string()], recovery);
        assert!(store.is_other_person(&new.public()));
        // So does the GitHub account it proved (#1207).
        assert_eq!(
            store
                .proven_account(&new.public())
                .map(|a| a.login.as_str()),
            Some("octocat")
        );
        assert_eq!(store.proven_account(&old.public()), None);
        assert_eq!(store.peers.len(), 2, "one entry for the boss, and carol's");
        assert!(store.peers.iter().all(|p| p.id != old.public()));
        // Applying it again changes nothing; a later rotation follows on from it.
        let before = store.clone();
        assert!(
            store
                .apply_successors(std::slice::from_ref(&statement), now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(store, before);
        let newer = SecretKey::generate();
        let next = crate::keys::KeySuccessor::sign(
            &new,
            newer.public(),
            now + 60,
            crate::keys::DEFAULT_GRACE,
        )
        .unwrap();
        // A hold until it proves its account again goes with it too: the newest key gets the
        // entry's grants back, and counts as having proved the account, once it proves it.
        assert!(store.hold(&new.public(), "GitHub reports octocat suspended", 2));
        store
            .apply_successors(&[statement, next], now + 60)
            .unwrap();
        assert!(store.is_held(&newer.public()) && !store.is_held(&new.public()));
        assert!(store.get_at(&newer.public(), now + 60).unwrap().paused);
        let mine = Own::default();
        store.own_accounts = vec![account("octocat")];
        assert!(!store.proved_own_account(&mine, &newer.public()));
        assert!(store.release(&newer.public()));
        assert!(store.proved_own_account(&mine, &newer.public()));
        let back = store.get_at(&newer.public(), now + 60).unwrap();
        assert!(back.can_delegate && !back.paused);
        assert_eq!(back.shares, ["data", "repo"]);
        assert_eq!(
            store.get_at(&newer.public(), now + 60).unwrap().name,
            "boss"
        );
        // Both older keys work as the newest until their grace periods end.
        assert_eq!(
            store.get_at(&old.public(), now + 60).unwrap().id,
            newer.public()
        );
        assert_eq!(
            store.get_at(&new.public(), now + 60).unwrap().id,
            newer.public()
        );
        // A key this allowlist never had moves nothing.
        let stranger = SecretKey::generate();
        let unknown = crate::keys::KeySuccessor::sign(
            &stranger,
            SecretKey::generate().public(),
            now,
            crate::keys::DEFAULT_GRACE,
        )
        .unwrap();
        let error = store.apply_successors(&[unknown], now).unwrap_err();
        assert_eq!(error.to_string(), "none of these keys is on this allowlist");
    }

    #[test]
    fn the_old_key_is_refused_after_the_grace_period() {
        let (old, new) = (SecretKey::generate(), SecretKey::generate());
        let now = 1_700_000_000;
        let (mut store, _, statement) = trusting(&old, &new, now);
        store
            .apply_successors(std::slice::from_ref(&statement), now)
            .unwrap();
        // Until the grace period ends, the old key works as the new one, with its grants.
        let last = statement.grace_until - 1;
        assert_eq!(store.get_at(&old.public(), last).unwrap().id, new.public());
        assert_eq!(store.retiring_for(&new.public()), [old.public()]);
        // From then on it is refused, and the new key keeps working.
        assert!(store.get_at(&old.public(), statement.grace_until).is_none());
        assert!(store.get_at(&new.public(), statement.grace_until).is_some());
        // Ignoring the new key refuses the old one at once too.
        store.ignore(new.public());
        assert!(store.get_at(&old.public(), now).is_none());
        assert!(store.ignored.contains(&old.public()));
    }

    #[test]
    fn a_successor_statement_not_signed_by_the_old_key_is_refused() {
        let (old, new) = (SecretKey::generate(), SecretKey::generate());
        let now = 1_700_000_000;
        let (mut store, boss, statement) = trusting(&old, &new, now);
        // Signed by the new key (or any other) instead of the old one.
        let forged = crate::keys::KeySuccessor {
            signature: crate::keys::KeySuccessor::sign(
                &new,
                SecretKey::generate().public(),
                now,
                crate::keys::DEFAULT_GRACE,
            )
            .unwrap()
            .signature,
            ..statement.clone()
        };
        let before = store.clone();
        let error = store.apply_successors(&[forged], now).unwrap_err();
        assert!(
            error.to_string().contains("isn't signed by that key"),
            "{error}"
        );
        assert_eq!(store, before);
        assert_eq!(store.get(&boss.id).unwrap().id, old.public());
        assert!(store.get_at(&new.public(), now).is_none());
        // A chain whose links don't follow on from each other is refused too.
        let stray = crate::keys::KeySuccessor::sign(
            &SecretKey::generate(),
            SecretKey::generate().public(),
            now,
            crate::keys::DEFAULT_GRACE,
        )
        .unwrap();
        assert!(store.apply_successors(&[statement, stray], now).is_err());
        assert_eq!(store, before);
    }

    #[test]
    fn a_revocation_signed_with_the_recovery_key_drops_the_key() {
        let (old, new) = (SecretKey::generate(), SecretKey::generate());
        let now = 1_700_000_000;
        let (mut store, _, statement) = trusting(&old, &new, now);
        let recovery = SecretKey::generate();
        store.recovery.clear();
        assert!(store.remember_recovery(&old.public(), recovery.public()));
        // A recovery key once known is never replaced, so a hello can't take it over.
        assert!(!store.remember_recovery(&old.public(), SecretKey::generate().public()));
        store.apply_successors(&[statement], now).unwrap();
        // A revocation another key signed is refused and drops nothing.
        let forged = crate::keys::Revocation {
            recovery: recovery.public(),
            ..crate::keys::Revocation::sign(&SecretKey::generate(), now)
        };
        assert!(store.apply_revocation(&forged, now).is_err());
        assert!(store.get_at(&new.public(), now).is_some());
        // One the recovery key signed drops the key it recovers, with the old one that
        // still worked as it.
        let revocation = crate::keys::Revocation::sign(&recovery, now);
        let dropped = store.apply_revocation(&revocation, now).unwrap();
        assert_eq!(dropped.names, ["boss"]);
        assert!(dropped.ids.contains(&new.public()) && dropped.ids.contains(&old.public()));
        for id in [new.public(), old.public()] {
            assert!(store.get_at(&id, now).is_none());
            assert!(store.ignored.contains(&id));
        }
        assert!(store.get_by_name("carol").is_some(), "other peers stay");
        assert!(
            store.apply_revocation(&revocation, now).is_err(),
            "nothing left to drop"
        );
    }
}
