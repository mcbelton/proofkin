//! Issue and redeem single-use machine invites.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, Utc};
use clap::Args;
use data_encoding::BASE64URL_NOPAD;
use iroh::endpoint::Connection;
use iroh::{EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::evidence::sha256_hex;
use crate::profile::{DEFAULT_GITHUB_HOST, validate_name};
use crate::store::{FileLock, write_atomic_private};
use crate::{Access, Network, Profile, Ticket, TrustStore, TrustedPeer};

/// A separate protocol: one bidirectional stream, with a 32-byte secret and FIN
/// from the joiner, then one reply byte (1 accepted, 0 refused) and FIN. No hello.
pub const ALPN: &[u8] = b"p2pagents-invite/1";
pub const ACCEPTED: u8 = 1;
const REFUSED: u8 = 0;
const SECRET_LEN: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

const PREFIX: &str = "p2pj1";
const DOMAIN: &[u8] = b"proofkin invite v1\0";
const SIGNATURE_LEN: usize = 64;
const MAX_CODE_LEN: usize = 8192;
pub const DEFAULT_LIFETIME: Duration = Duration::from_secs(24 * 3600);
const MAX_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub shares: Vec<InvitedShare>,
    pub checks: BTreeMap<String, String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvitedShare {
    pub name: String,
    pub repo: Option<String>,
    /// The boss's accounts make its repository a work repository (#2311, see
    /// [`crate::work_guard`]), which the joining machine, a fresh profile marking no account,
    /// can't tell by itself: it clones it only where it is company-managed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work: bool,
}

impl Setup {
    pub fn from_args(
        shares: &[String],
        checks: &[String],
        model: Option<String>,
        effort: Option<String>,
    ) -> Result<Self> {
        let setup = Self {
            shares: shares
                .iter()
                .map(|share| {
                    let (name, repo) = share
                        .split_once('=')
                        .map_or((share.as_str(), None), |(name, repo)| (name, Some(repo)));
                    InvitedShare {
                        name: name.trim().to_owned(),
                        repo: repo.map(|repo| repo.trim().to_owned()),
                        work: false,
                    }
                })
                .collect(),
            checks: crate::shares::parse_checks(checks)?,
            model: model.map(|model| model.trim().to_owned()),
            effort: effort.map(|effort| effort.trim().to_ascii_lowercase()),
        };
        setup.validate()?;
        Ok(setup)
    }

    fn validate(&self) -> Result<()> {
        let mut names = HashSet::new();
        for share in &self.shares {
            validate_name(&share.name).context("invalid invited folder name")?;
            ensure!(
                share.name != crate::shares::DATA_SHARE,
                "'data' is the built-in read-only share; choose another folder name"
            );
            ensure!(
                names.insert(&share.name),
                "folder '{}' is listed twice",
                share.name
            );
            if let Some(repo) = &share.repo {
                ensure!(
                    repo.bytes().filter(|&b| b == b'/').count() == 1,
                    "give the repository for '{}' as OWNER/REPO",
                    share.name
                );
                crate::github::parse_repo(repo, DEFAULT_GITHUB_HOST)?;
            }
        }
        ensure!(
            self.checks.is_empty() || !self.shares.is_empty(),
            "give a folder with --share to set up checks"
        );
        for (name, command) in &self.checks {
            validate_name(name).context("invalid check name")?;
            ensure!(!command.trim().is_empty(), "check '{name}' has no command");
        }
        if let Some(model) = &self.model {
            crate::models::check_name(model.trim())?;
        }
        if let Some(effort) = &self.effort {
            crate::models::check_effort(effort)?;
        }
        Ok(())
    }

    /// Marks each folder whose repository the accounts of `profile`, the boss's, make a work
    /// repository on its GitHub host (#2311, see [`crate::work_guard::WorkAccounts::reason`]),
    /// for the joining machine, which can't tell by itself.
    fn mark_work(&mut self, profile: &Profile) {
        let work = crate::work_guard::WorkAccounts::or_strict(profile);
        let host = profile
            .github_host()
            .unwrap_or_else(|| DEFAULT_GITHUB_HOST.to_owned());
        for share in &mut self.shares {
            share.work = share
                .repo
                .as_deref()
                .is_some_and(|repo| work.reason(&host, repo).is_some());
        }
    }
}

/// The boss answered an invite and refused it: running the same join again can't help.
#[derive(Debug)]
pub struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "the boss refused the invite (it may be used, expired or revoked); ask the boss for a new one",
        )
    }
}

impl std::error::Error for Refused {}

/// Deliberately not `Debug`: neither the invite nor its secret is log data.
#[derive(Serialize, Deserialize)]
pub struct Invite {
    pub boss: Ticket,
    pub name: String,
    pub setup: Setup,
    pub expires_at: i64,
    secret: [u8; SECRET_LEN],
}

impl Invite {
    pub fn secret(&self) -> &[u8; SECRET_LEN] {
        &self.secret
    }

    /// Reads the setup only if it is signed by the key in the boss's ticket and hasn't expired.
    pub fn parse(code: &str) -> Result<Self> {
        Self::parse_at(code, Utc::now().timestamp())
    }

    fn parse_at(code: &str, now: i64) -> Result<Self> {
        let invite = Self::parse_signed(code)?;
        ensure!(now < invite.expires_at, "this invite expired");
        Ok(invite)
    }

    /// Read the launch settings of a redeemed invite without redeeming it again.
    pub(crate) fn parse_signed(code: &str) -> Result<Self> {
        let invalid = || anyhow!("invalid Proofkin invite");
        let code = code.trim();
        let body = code
            .strip_prefix(PREFIX)
            .filter(|_| code.len() <= MAX_CODE_LEN)
            .ok_or_else(invalid)?;
        let mut signed = DOMAIN.to_vec();
        signed.extend(
            BASE64URL_NOPAD
                .decode(body.as_bytes())
                .map_err(|_| invalid())?,
        );
        let split = signed
            .len()
            .checked_sub(SIGNATURE_LEN)
            .filter(|&split| split > DOMAIN.len())
            .ok_or_else(invalid)?;
        let (payload, signature) = signed.split_at(split);
        let signature = Signature::from_bytes(signature.try_into().map_err(|_| invalid())?);
        let invite: Self =
            serde_json::from_slice(&payload[DOMAIN.len()..]).map_err(|_| invalid())?;
        invite
            .boss
            .addr
            .id
            .verify(payload, &signature)
            .map_err(|_| invalid())?;
        validate_name(&invite.name).map_err(|_| invalid())?;
        validate_name(&invite.boss.name).map_err(|_| invalid())?;
        invite.setup.validate().map_err(|_| invalid())?;
        Ok(invite)
    }

    /// A ticket with direct addresses but no relay can come from a LAN-only boss.
    pub(crate) fn network(&self) -> Network {
        if self.boss.addr.relay_urls().next().is_none()
            && self.boss.addr.ip_addrs().next().is_some()
        {
            Network::Local
        } else {
            Network::Internet
        }
    }

    pub(crate) async fn submit(
        &self,
        key: SecretKey,
        network: Network,
        services: &crate::network::NetworkServices,
    ) -> Result<()> {
        ensure!(
            Utc::now().timestamp() < self.expires_at,
            "this invite expired"
        );
        let builder = crate::network::endpoint_builder(network, services, None)?;
        let endpoint = builder
            .secret_key(key)
            .bind()
            .await
            .context("starting the invite connection")?;
        let reply = async {
            let conn = timeout(
                Duration::from_secs(20),
                endpoint.connect(self.boss.addr.clone(), ALPN),
            )
            .await
            .context("timed out connecting to the boss; is its agent running?")?
            .context("could not connect to the boss's invite service")?;
            timeout(Duration::from_secs(15), async {
                let (mut send, mut recv) = conn.open_bi().await?;
                send.write_all(self.secret()).await?;
                send.finish()?;
                Ok::<_, anyhow::Error>(recv.read_to_end(1).await?)
            })
            .await
            .context("timed out waiting for the boss to answer the invite")?
        }
        .await;
        endpoint.close().await;
        match reply
            .context("the invite exchange did not complete")?
            .as_slice()
        {
            [ACCEPTED] => Ok(()),
            [REFUSED] => Err(Refused.into()),
            _ => bail!("the boss sent an invalid invite reply"),
        }
    }

    fn encode(&self, key: &SecretKey) -> Result<String> {
        let mut signed = DOMAIN.to_vec();
        serde_json::to_writer(&mut signed, self).context("encoding the invite")?;
        let signature = key.sign(&signed);
        signed.extend(signature.to_bytes());
        let code = format!(
            "{PREFIX}{}",
            BASE64URL_NOPAD.encode(&signed[DOMAIN.len()..])
        );
        ensure!(
            code.len() <= MAX_CODE_LEN,
            "the invite is too long; shorten its setup"
        );
        Ok(code)
    }
}

#[derive(Serialize, Deserialize)]
struct Entry {
    name: String,
    secret_hash: String,
    expires_at: i64,
    used: bool,
}

fn load(path: &Path) -> Result<Vec<Entry>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| anyhow!("invalid invite store")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).context("reading the invite store"),
    }
}

fn save(path: &Path, entries: &[Entry]) -> Result<()> {
    write_atomic_private(path, &serde_json::to_vec_pretty(entries)?)
        .context("saving the invite store")
}

/// Keeps the running boss's public ticket for the CLI, including its LAN addresses.
pub fn publish_ticket(profile: &Profile, ticket: &Ticket) -> Result<()> {
    write_atomic_private(
        &profile.dir.join("invite-ticket"),
        ticket.encode().as_bytes(),
    )
}

fn boss_ticket(profile: &Profile, id: EndpointId) -> Result<Ticket> {
    if profile.is_running() {
        match std::fs::read_to_string(profile.dir.join("invite-ticket")) {
            Ok(text) => {
                let ticket = Ticket::parse(&text).map_err(|_| anyhow!("invalid running ticket"))?;
                if ticket.addr.id == id {
                    return Ok(ticket);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("reading the running boss's ticket"),
        }
    }
    // The usual internet address lookup can dial the id once the boss is online.
    Ok(Ticket {
        name: profile.name.clone(),
        addr: id.into(),
    })
}

pub fn create(
    profile: &Profile,
    name: Option<&str>,
    setup: Setup,
    lifetime: Duration,
) -> Result<String> {
    create_with_ticket(profile, name, setup, lifetime, |id| {
        boss_ticket(profile, id)
    })
}

pub(crate) fn create_with_ticket(
    profile: &Profile,
    name: Option<&str>,
    setup: Setup,
    lifetime: Duration,
    ticket: impl FnOnce(EndpointId) -> Result<Ticket>,
) -> Result<String> {
    ensure!(
        profile.config.owner.is_none(),
        "a digital worker can't invite other machines"
    );
    let signer = profile.identity()?;
    let boss = ticket(signer.public())?;
    ensure!(
        boss.addr.id == signer.public(),
        "the running agent's key doesn't match its profile"
    );
    let name = name.map(str::to_owned).unwrap_or_else(|| {
        let suffix = data_encoding::HEXLOWER.encode(&SecretKey::generate().to_bytes()[..4]);
        format!("worker-{suffix}")
    });
    issue(
        profile,
        &signer,
        boss,
        name,
        setup,
        lifetime,
        Utc::now().timestamp(),
    )
}

fn issue(
    profile: &Profile,
    signer: &SecretKey,
    boss: Ticket,
    name: String,
    mut setup: Setup,
    lifetime: Duration,
    now: i64,
) -> Result<String> {
    ensure!(
        lifetime.as_secs() > 0 && lifetime <= MAX_LIFETIME,
        "an invite must last from 1 second to 7 days"
    );
    validate_name(&name).context("invalid invite name")?;
    ensure!(
        name != profile.name && name != boss.name,
        "use a name other than the boss's name"
    );
    setup.validate()?;
    setup.mark_work(profile);
    let invite = Invite {
        boss,
        name,
        setup,
        expires_at: now + i64::try_from(lifetime.as_secs())?,
        secret: SecretKey::generate().to_bytes(),
    };
    let code = invite.encode(signer)?;
    let path = profile.dir.join("invites.json");
    let _lock = FileLock::acquire(&path)?;
    let mut entries = load(&path)?;
    if profile.trust()?.get_by_name(&invite.name).is_some() {
        bail!("'{}' is already on the allowlist", invite.name);
    }
    if entries
        .iter()
        .any(|entry| entry.name == invite.name && !entry.used && now < entry.expires_at)
    {
        bail!(
            "'{}' already has a pending invite; revoke it first",
            invite.name
        );
    }
    entries.retain(|entry| entry.name != invite.name);
    entries.push(Entry {
        name: invite.name,
        secret_hash: sha256_hex(&invite.secret),
        expires_at: invite.expires_at,
        used: false,
    });
    save(&path, &entries)?;
    Ok(code)
}

/// The web UI lists only unused, unexpired invites, without their setup or secrets.
#[derive(Serialize)]
pub(crate) struct OpenInvite {
    name: String,
    expires_at: i64,
}

pub(crate) fn open_invites(profile: &Profile) -> Result<Vec<OpenInvite>> {
    let entries = load(&profile.dir.join("invites.json"))?;
    let now = Utc::now().timestamp();
    let mut open: Vec<_> = entries
        .into_iter()
        .filter(|entry| !entry.used && now < entry.expires_at)
        .map(|entry| OpenInvite {
            name: entry.name,
            expires_at: entry.expires_at,
        })
        .collect();
    open.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(open)
}

pub fn revoke(profile: &Profile, name: &str) -> Result<()> {
    validate_name(name).context("invalid invite name")?;
    let path = profile.dir.join("invites.json");
    let _lock = FileLock::acquire(&path)?;
    let mut entries = load(&path)?;
    let before = entries.len();
    entries.retain(|entry| entry.name != name);
    ensure!(entries.len() != before, "no invite named '{name}'");
    save(&path, &entries)
}

pub(crate) fn redeem(
    profile: &Profile,
    live: &Mutex<TrustStore>,
    id: EndpointId,
    secret: [u8; SECRET_LEN],
) -> Result<String> {
    redeem_with_clock(profile, live, id, secret, || Utc::now().timestamp())
}

fn redeem_with_clock(
    profile: &Profile,
    live: &Mutex<TrustStore>,
    id: EndpointId,
    secret: [u8; SECRET_LEN],
    now: impl FnOnce() -> i64,
) -> Result<String> {
    let path = profile.dir.join("invites.json");
    let _lock = FileLock::acquire(&path)?;
    let mut entries = load(&path)?;
    let hash = sha256_hex(&secret);
    let entry = entries
        .iter_mut()
        .find(|entry| entry.secret_hash == hash)
        .context("invalid invite")?;
    ensure!(!entry.used, "invite already used");
    let trust_path = profile.trust_path();
    let _trust_lock = FileLock::acquire(&trust_path)?;
    let mut saved = profile.trust()?;
    let mut live = live.lock().unwrap();
    ensure!(now() < entry.expires_at, "invite expired");
    validate_name(&entry.name).context("invalid invite name")?;
    for trust in [&saved, &*live] {
        ensure!(trust.get(&id).is_none(), "peer already on the allowlist");
        ensure!(
            trust.get_by_name(&entry.name).is_none(),
            "name already on the allowlist"
        );
    }
    let name = entry.name.clone();
    let peer = TrustedPeer {
        name: name.clone(),
        id,
        addrs: Default::default(),
        can_delegate: false,
        can_upgrade: false,
        can_control: false,
        paused: false,
        tasks_per_hour: 0,
        access: Access::ReadOnly,
        shares: Vec::new(),
        m365: None,
        own: true,
        github: None,
        agents: Vec::new(),
    };
    // Spend under both file locks before granting access. An interrupted write can
    // cost an invite, but can never let that invite admit two different keys.
    entry.used = true;
    save(&path, &entries)?;
    saved.allow(peer.clone());
    saved.save(&trust_path)?;
    live.allow(peer);
    Ok(name)
}

/// A report for the boss, never part of the invite reply.
#[derive(Debug, PartialEq, Eq)]
pub enum Activity {
    Joined(String),
    Refused { id: EndpointId, reason: String },
}

impl Activity {
    pub fn text(&self) -> String {
        match self {
            Self::Joined(name) => format!("{name} joined with an invite"),
            Self::Refused { id, reason } => {
                format!("Refused an invite from {} ({reason})", id.fmt_short())
            }
        }
    }
}

const ATTEMPTS_PER_WINDOW: u8 = 3;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const MAX_RATE_PEERS: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
enum Limit {
    Allow,
    Report,
    Drop,
}

#[derive(Default)]
struct RateLimit(HashMap<EndpointId, (Instant, u8)>);

impl RateLimit {
    fn check(&mut self, id: EndpointId, now: Instant) -> Limit {
        if self.0.len() >= MAX_RATE_PEERS && !self.0.contains_key(&id) {
            self.0
                .retain(|_, (start, _)| now.duration_since(*start) < RATE_WINDOW);
            if self.0.len() >= MAX_RATE_PEERS {
                return Limit::Drop;
            }
        }
        let (start, count) = self.0.entry(id).or_insert((now, 0));
        if now.duration_since(*start) >= RATE_WINDOW {
            (*start, *count) = (now, 0);
        }
        *count = count.saturating_add(1);
        match *count {
            n if n <= ATTEMPTS_PER_WINDOW => Limit::Allow,
            n if n == ATTEMPTS_PER_WINDOW + 1 => Limit::Report,
            _ => Limit::Drop,
        }
    }
}

#[derive(Clone)]
pub struct Acceptor(Arc<Listener>);

struct Listener {
    profile: Profile,
    activity: mpsc::Sender<Activity>,
    rate: Mutex<RateLimit>,
}

impl Acceptor {
    pub fn new(profile: Profile) -> (Self, mpsc::Receiver<Activity>) {
        let (activity, rx) = mpsc::channel(64);
        let listener = Listener {
            profile,
            activity,
            rate: Mutex::default(),
        };
        (Self(Arc::new(listener)), rx)
    }

    pub(crate) async fn accept(
        &self,
        conn: Connection,
        redeem: impl FnOnce(&Profile, EndpointId, [u8; SECRET_LEN]) -> Result<String> + Send + 'static,
    ) {
        let id = conn.remote_id();
        let limit = self.0.rate.lock().unwrap().check(id, Instant::now());
        if limit != Limit::Allow {
            if limit == Limit::Report {
                let _ = self.0.activity.try_send(Activity::Refused {
                    id,
                    reason: "rate limit".into(),
                });
            }
            conn.close(1u32.into(), b"invite rate limit");
            return;
        }
        // A bounded queue also caps in-flight invite exchanges, before any stream is read.
        let Ok(activity) = self.0.activity.try_reserve() else {
            conn.close(1u32.into(), b"invite service busy");
            return;
        };
        let Ok(Ok((mut send, mut recv))) = timeout(IO_TIMEOUT, conn.accept_bi()).await else {
            activity.send(Activity::Refused {
                id,
                reason: "no invite request".into(),
            });
            conn.close(1u32.into(), b"no invite request");
            return;
        };
        let result = match timeout(IO_TIMEOUT, recv.read_to_end(SECRET_LEN)).await {
            Ok(Ok(bytes)) if bytes.len() == SECRET_LEN => {
                let secret = bytes.try_into().expect("checked invite secret length");
                let profile = self.0.profile.clone();
                tokio::task::spawn_blocking(move || redeem(&profile, id, secret))
                    .await
                    .unwrap_or_else(|_| Err(anyhow!("could not redeem the invite")))
            }
            _ => Err(anyhow!("invalid invite request")),
        };
        let (report, reply) = match result {
            Ok(name) => (Activity::Joined(name), ACCEPTED),
            Err(error) => (
                Activity::Refused {
                    id,
                    reason: error.to_string(),
                },
                REFUSED,
            ),
        };
        let _ = timeout(IO_TIMEOUT, async {
            send.write_all(&[reply]).await?;
            send.finish()?;
            // Let the reply reach the joiner before closing its one-use connection.
            send.stopped().await?;
            anyhow::Ok(())
        })
        .await;
        conn.close(0u32.into(), b"invite exchange ended");
        activity.send(report);
    }
}

pub fn parse_lifetime(input: &str) -> std::result::Result<Duration, String> {
    let invalid = || "give an expiry from 1s to 7d (e.g. 30m, 24h, 7d)".to_owned();
    let input = input.trim();
    let unit = match input.as_bytes().last() {
        Some(b's') => 1,
        Some(b'm') => 60,
        Some(b'h') => 3600,
        Some(b'd') => 24 * 3600,
        _ => return Err(invalid()),
    };
    input[..input.len() - 1]
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|n| (1..=MAX_LIFETIME.as_secs()).contains(n))
        .map(Duration::from_secs)
        .ok_or_else(invalid)
}

#[derive(Args)]
pub struct InviteArgs {
    /// Name to give the new machine on your allowlist (default: a generated worker name).
    name: Option<String>,
    /// The boss's profile.
    #[arg(long)]
    profile: String,
    /// Folder to set up on the worker, optionally from a repository (repeatable).
    #[arg(long, value_name = "FOLDER[=OWNER/REPO]")]
    share: Vec<String>,
    /// Check to run in each invited folder (repeatable).
    #[arg(long, value_name = "NAME=COMMAND")]
    check: Vec<String>,
    /// Default model for the worker.
    #[arg(long)]
    model: Option<String>,
    /// Default reasoning effort for the worker.
    #[arg(long)]
    effort: Option<String>,
    /// How long the invite works (default: 24h, maximum: 7d).
    #[arg(long, value_parser = parse_lifetime)]
    expires: Option<Duration>,
    /// List invites without showing their codes.
    #[arg(long, conflicts_with_all = ["name", "share", "check", "model", "effort", "expires", "revoke"])]
    list: bool,
    /// Take back an invite (this doesn't remove a peer that already joined).
    #[arg(long, conflicts_with_all = ["name", "share", "check", "model", "effort", "expires"], value_name = "NAME")]
    revoke: Option<String>,
}

impl InviteArgs {
    pub fn run(self) -> Result<()> {
        let profile = Profile::open(&self.profile)?;
        if self.list {
            let mut entries = load(&profile.dir.join("invites.json"))?;
            if entries.is_empty() {
                println!("No invites for '{}'.", profile.name);
            }
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            let now = Utc::now().timestamp();
            for entry in entries {
                let status = if entry.used {
                    "used"
                } else if now >= entry.expires_at {
                    "expired"
                } else {
                    "pending"
                };
                let expiry = DateTime::from_timestamp(entry.expires_at, 0)
                    .context("invalid invite expiry")?;
                println!(
                    "{}: {status} (expiry {})",
                    entry.name,
                    expiry.format("%Y-%m-%d %H:%M:%S UTC")
                );
            }
        } else if let Some(name) = self.revoke {
            revoke(&profile, &name)?;
            println!("Revoked invite '{name}'.");
        } else {
            let setup = Setup::from_args(&self.share, &self.check, self.model, self.effort)?;
            let lifetime = self.expires.unwrap_or(DEFAULT_LIFETIME);
            let code = create(&profile, self.name.as_deref(), setup, lifetime)?;
            println!("proofkin join {code}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Agent, AgentConfig, Event, Network};
    use iroh::{Endpoint, EndpointAddr, endpoint::presets};

    const NOW: i64 = 1_800_000_000;

    struct Boss {
        _dir: tempfile::TempDir,
        profile: Profile,
        signer: SecretKey,
    }

    impl Boss {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let profile = Profile::open_in(dir.path(), "boss").unwrap();
            Self {
                _dir: dir,
                profile,
                signer: SecretKey::generate(),
            }
        }

        fn ticket(&self) -> Ticket {
            Ticket {
                name: "boss".into(),
                addr: self.signer.public().into(),
            }
        }

        fn issue(&self, setup: Setup) -> String {
            issue(
                &self.profile,
                &self.signer,
                self.ticket(),
                "laptop".into(),
                setup,
                DEFAULT_LIFETIME,
                NOW,
            )
            .unwrap()
        }

        fn claim(
            &self,
            live: &Mutex<TrustStore>,
            id: EndpointId,
            invite: &Invite,
        ) -> Result<String> {
            redeem_with_clock(&self.profile, live, id, *invite.secret(), || NOW)
        }
    }

    #[test]
    fn invite_code_round_trips_and_only_its_hash_and_status_are_saved() {
        let boss = Boss::new();
        let setup = Setup::from_args(
            &["shop=acme/shop".into(), "scratch".into()],
            &[
                "test=echo expected=value".into(),
                "lint=npm run lint".into(),
            ],
            Some("claude-sonnet-5.5".into()),
            Some("High".into()),
        )
        .unwrap();
        let code = boss.issue(setup.clone());
        assert!(code.starts_with("p2pj1"));
        let invite = Invite::parse_at(&code, NOW).unwrap();
        assert_eq!(invite.boss, boss.ticket());
        assert_eq!(invite.name, "laptop");
        assert_eq!(invite.setup, setup);
        assert_eq!(invite.setup.shares[0].repo.as_deref(), Some("acme/shop"));
        assert_eq!(invite.setup.shares[1].repo, None);
        assert_eq!(invite.setup.checks["test"], "echo expected=value");
        assert_eq!(invite.setup.effort.as_deref(), Some("high"));
        assert_eq!(invite.expires_at, NOW + 24 * 3600);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(boss.profile.dir.join("invites.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved,
            serde_json::json!([{
                "name": "laptop",
                "secret_hash": sha256_hex(invite.secret()),
                "expires_at": invite.expires_at,
                "used": false,
            }])
        );
    }

    #[test]
    fn editing_the_signed_setup_refuses_the_invite_without_echoing_it() {
        let boss = Boss::new();
        let setup =
            Setup::from_args(&["shop".into()], &["test=echo expected".into()], None, None).unwrap();
        let code = boss.issue(setup);
        let mut bytes = BASE64URL_NOPAD
            .decode(&code.as_bytes()[PREFIX.len()..])
            .unwrap();
        let command = b"echo expected";
        let start = bytes
            .windows(command.len())
            .position(|slice| slice == command)
            .unwrap();
        bytes[start] = b'E';
        let changed = format!("{PREFIX}{}", BASE64URL_NOPAD.encode(&bytes));
        assert_eq!(
            Invite::parse_at(&changed, NOW).err().unwrap().to_string(),
            "invalid Proofkin invite"
        );
    }

    #[test]
    fn invite_expiry_is_checked_by_both_the_parser_and_boss() {
        let boss = Boss::new();
        let code = boss.issue(Setup::default());
        let invite = Invite::parse_at(&code, NOW).unwrap();
        assert!(Invite::parse_at(&code, invite.expires_at - 1).is_ok());
        assert_eq!(
            Invite::parse_at(&code, invite.expires_at)
                .err()
                .unwrap()
                .to_string(),
            "this invite expired"
        );
        let live = Mutex::new(TrustStore::default());
        let id = SecretKey::generate().public();
        let answer = redeem_with_clock(&boss.profile, &live, id, *invite.secret(), || {
            invite.expires_at
        });
        assert_eq!(answer.unwrap_err().to_string(), "invite expired");
        assert!(boss.profile.trust().unwrap().peers.is_empty());
        assert!(!load(&boss.profile.dir.join("invites.json")).unwrap()[0].used);
    }

    #[test]
    fn invite_lifetime_allows_up_to_seven_days() {
        assert_eq!(parse_lifetime("24h"), Ok(DEFAULT_LIFETIME));
        assert_eq!(parse_lifetime("7d"), Ok(MAX_LIFETIME));
        for bad in ["0s", "169h", "", "30", "10 days", "18446744073709551615d"] {
            assert!(parse_lifetime(bad).is_err());
        }
    }

    #[test]
    fn racing_to_redeem_an_invite_grants_only_one_key_chat_access() {
        let boss = Boss::new();
        let invite = Invite::parse_at(&boss.issue(Setup::default()), NOW).unwrap();
        let live = Mutex::new(TrustStore::default());
        let left = SecretKey::generate().public();
        let right = SecretKey::generate().public();
        let start = std::sync::Barrier::new(2);
        let [first, second] = std::thread::scope(|scope| {
            let claim = |id| {
                start.wait();
                boss.claim(&live, id, &invite)
            };
            let a = scope.spawn(move || claim(left));
            let b = scope.spawn(move || claim(right));
            [a.join().unwrap(), b.join().unwrap()]
        });
        let (winner, accepted, refused) = if first.is_ok() {
            (left, first, second)
        } else {
            (right, second, first)
        };
        assert_eq!(accepted.unwrap(), "laptop");
        assert_eq!(refused.unwrap_err().to_string(), "invite already used");
        let saved = boss.profile.trust().unwrap();
        assert_eq!(saved, *live.lock().unwrap());
        assert_eq!(saved.peers.len(), 1);
        let peer = saved.get(&winner).unwrap();
        assert_eq!(peer.name, "laptop");
        assert!(peer.own);
        assert!(!peer.can_delegate);
        assert_eq!(peer.tasks_per_hour, 0);
        assert!(peer.shares.is_empty() && peer.m365.is_none() && peer.agents.is_empty());
        assert!(load(&boss.profile.dir.join("invites.json")).unwrap()[0].used);
    }

    #[test]
    fn an_invite_does_not_replace_an_existing_allowlist_entry() {
        let boss = Boss::new();
        let invite = Invite::parse_at(&boss.issue(Setup::default()), NOW).unwrap();
        let incumbent = TrustedPeer {
            name: "laptop".into(),
            id: SecretKey::generate().public(),
            addrs: Default::default(),
            can_delegate: true,
            can_upgrade: false,
            can_control: false,
            paused: false,
            tasks_per_hour: 5,
            access: Access::Full,
            shares: vec!["shop".into()],
            m365: None,
            own: false,
            github: None,
            agents: Vec::new(),
        };
        let (_, saved) = boss
            .profile
            .update_trust(|trust| {
                trust.allow(incumbent);
                Ok(())
            })
            .unwrap();
        let live = Mutex::new(saved.clone());
        let result = boss.claim(&live, SecretKey::generate().public(), &invite);
        assert_eq!(
            result.unwrap_err().to_string(),
            "name already on the allowlist"
        );
        assert_eq!(boss.profile.trust().unwrap(), saved);
        assert_eq!(*live.lock().unwrap(), saved);
        assert!(!load(&boss.profile.dir.join("invites.json")).unwrap()[0].used);
    }

    #[test]
    fn revoking_an_invite_by_name_prevents_redemption() {
        let boss = Boss::new();
        let invite = Invite::parse_at(&boss.issue(Setup::default()), NOW).unwrap();
        revoke(&boss.profile, "laptop").unwrap();
        assert!(
            load(&boss.profile.dir.join("invites.json"))
                .unwrap()
                .is_empty()
        );
        let live = Mutex::new(TrustStore::default());
        let result = boss.claim(&live, SecretKey::generate().public(), &invite);
        assert_eq!(result.unwrap_err().to_string(), "invalid invite");
        assert!(boss.profile.trust().unwrap().peers.is_empty());
    }

    #[test]
    fn invite_answers_are_rate_limited_per_peer_and_the_window_resets() {
        let mut rate = RateLimit::default();
        let now = Instant::now();
        let laptop = SecretKey::generate().public();
        for _ in 0..ATTEMPTS_PER_WINDOW {
            assert_eq!(rate.check(laptop, now), Limit::Allow);
        }
        assert_eq!(rate.check(laptop, now), Limit::Report);
        assert_eq!(
            rate.check(laptop, now + RATE_WINDOW - Duration::from_secs(1)),
            Limit::Drop
        );
        assert_eq!(
            rate.check(SecretKey::generate().public(), now),
            Limit::Allow
        );
        assert_eq!(rate.check(laptop, now + RATE_WINDOW), Limit::Allow);
    }

    async fn attempt(endpoint: &Endpoint, boss: EndpointAddr, body: &[u8]) -> u8 {
        timeout(Duration::from_secs(10), async {
            let conn = endpoint.connect(boss, ALPN).await.unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(body).await.unwrap();
            send.finish().unwrap();
            let answer = recv.read_to_end(1).await.unwrap();
            assert_eq!(answer.len(), 1);
            let _ = conn.closed().await;
            answer[0]
        })
        .await
        .unwrap()
    }

    async fn next_report(activity: &mut mpsc::Receiver<Activity>) -> Activity {
        timeout(Duration::from_secs(10), activity.recv())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn the_invite_alpn_only_redeems_and_the_peer_protocol_still_checks_the_allowlist() {
        let boss = Boss::new();
        let mut config = AgentConfig::new("boss", boss.signer.clone());
        config.network = Network::Local;
        let (acceptor, mut activity) = Acceptor::new(boss.profile.clone());
        let (agent, mut events) = Agent::bind_with_invites(config, acceptor).await.unwrap();
        let now = Utc::now().timestamp();
        let ticket = Ticket {
            name: "boss".into(),
            addr: agent.addr(),
        };
        let code = issue(
            &boss.profile,
            &boss.signer,
            ticket,
            "laptop".into(),
            Setup::default(),
            DEFAULT_LIFETIME,
            now,
        )
        .unwrap();
        let invite = Invite::parse(&code).unwrap();
        let worker_signer = SecretKey::generate();
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(worker_signer.clone())
            .bind()
            .await
            .unwrap();
        let id = endpoint.id();
        let _ = timeout(
            Duration::from_secs(10),
            endpoint.connect(agent.addr(), crate::protocol::ALPN),
        )
        .await
        .unwrap();
        let event = timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap();
        assert_eq!(event, Some(Event::PeerRejected { id, count: None }));
        assert!(agent.trusted().peers.is_empty());

        assert_eq!(
            attempt(&endpoint, invite.boss.addr.clone(), &[0; SECRET_LEN]).await,
            REFUSED
        );
        assert_eq!(
            next_report(&mut activity).await,
            Activity::Refused {
                id,
                reason: "invalid invite".into()
            }
        );
        assert_eq!(
            attempt(&endpoint, invite.boss.addr.clone(), invite.secret()).await,
            ACCEPTED
        );
        assert_eq!(
            next_report(&mut activity).await.text(),
            "laptop joined with an invite"
        );
        assert!(
            agent.peers().is_empty(),
            "the invite connection is not a peer connection"
        );
        assert_eq!(
            attempt(&endpoint, invite.boss.addr.clone(), invite.secret()).await,
            REFUSED
        );
        assert_eq!(
            next_report(&mut activity).await,
            Activity::Refused {
                id,
                reason: "invite already used".into()
            }
        );
        endpoint.close().await;

        let mut config = AgentConfig::new("laptop", worker_signer);
        config.network = Network::Local;
        config.trust.allow(TrustedPeer {
            name: "boss".into(),
            id: agent.id(),
            addrs: agent.addr().addrs,
            ..agent.trusted().get(&id).unwrap().clone()
        });
        let (worker, _worker_events) = Agent::bind(config).await.unwrap();
        worker.connect(agent.addr()).await.unwrap();
        let event = timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap();
        assert_eq!(
            event,
            Some(Event::PeerConnected {
                name: "laptop".into(),
                id
            })
        );
        worker.shutdown().await;
        agent.shutdown().await;
    }
}
