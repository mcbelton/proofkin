//! Rotating and revoking an agent's identity key (#1211).
//!
//! A successor statement, signed by an old key, names the key that replaces it: a peer that
//! trusts the old key moves that trust, with its grants, to the new one (see
//! [`crate::trust::TrustStore::apply_successors`]), and the old key works there only until the
//! statement's grace period ends. A revocation, signed by the recovery key an owner makes at
//! setup and keeps offline, drops every key that recovery key recovers on the peers that
//! receive it. Both travel over their own protocol ([`ALPN`]), which any key may dial: what
//! they change, their signatures decide.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use data_encoding::HEXLOWER_PERMISSIVE;
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::{Network, Profile};

/// One bidirectional stream: a JSON [`Request`] and FIN from the dialer, then a JSON
/// [`Reply`] and FIN.
pub const ALPN: &[u8] = b"proofkin-keys/1";
const SUCCESSOR_DOMAIN: &[u8] = b"proofkin key successor v1\0";
const REVOCATION_DOMAIN: &[u8] = b"proofkin key revocation v1\0";
/// How long a rotated key keeps working on the peers that moved their trust, by default.
pub const DEFAULT_GRACE: Duration = Duration::from_secs(24 * 3600);
/// The longest grace period a successor statement may give.
pub const MAX_GRACE: Duration = Duration::from_secs(30 * 24 * 3600);
/// How far ahead of the receiver's clock a statement's time may be.
const CLOCK_SKEW: u64 = 3600;
/// The most successor statements one request may carry.
pub const MAX_CHAIN: usize = 64;
const MAX_MESSAGE: usize = 256 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const RATE_WINDOW: Duration = Duration::from_secs(60);
const REQUESTS_PER_WINDOW: u8 = 10;
const MAX_RATE_PEERS: usize = 1024;

/// That the key `old` hands its trust to the key `new`, signed by `old`. The old key keeps
/// working until `grace_until` on the peers that move their trust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySuccessor {
    pub old: EndpointId,
    pub new: EndpointId,
    /// When it was signed, in Unix seconds.
    pub issued: u64,
    /// When the old key stops working, in Unix seconds.
    pub grace_until: u64,
    /// The old key's signature, in hex.
    pub signature: String,
}

impl KeySuccessor {
    /// The statement, signed by `old`, that `new` replaces it from `issued` (Unix seconds),
    /// the old key working on for `grace`.
    pub fn sign(old: &SecretKey, new: EndpointId, issued: u64, grace: Duration) -> Result<Self> {
        ensure!(
            grace <= MAX_GRACE,
            "the grace period can't be longer than {} days",
            MAX_GRACE.as_secs() / (24 * 3600)
        );
        ensure!(new != old.public(), "the new key is the old key");
        let mut statement = Self {
            old: old.public(),
            new,
            issued,
            grace_until: issued.saturating_add(grace.as_secs()),
            signature: String::new(),
        };
        statement.signature = sign(old, &statement.payload());
        Ok(statement)
    }

    fn payload(&self) -> Vec<u8> {
        let mut bytes = SUCCESSOR_DOMAIN.to_vec();
        bytes.extend(
            format!(
                "{} {} {} {}",
                self.old, self.new, self.issued, self.grace_until
            )
            .as_bytes(),
        );
        bytes
    }

    /// Checks that the old key signed it, and that its times make sense at `now` (Unix
    /// seconds).
    pub fn verify(&self, now: u64) -> Result<()> {
        verify(&self.old, &self.payload(), &self.signature).map_err(|_| {
            anyhow!(
                "the successor statement for {} isn't signed by that key",
                self.old.fmt_short()
            )
        })?;
        ensure!(
            self.old != self.new,
            "the successor statement names the same key"
        );
        ensure!(
            self.issued <= now.saturating_add(CLOCK_SKEW),
            "the successor statement is dated in the future"
        );
        ensure!(
            self.grace_until >= self.issued
                && self.grace_until - self.issued <= MAX_GRACE.as_secs(),
            "the successor statement's grace period is longer than {} days",
            MAX_GRACE.as_secs() / (24 * 3600)
        );
        Ok(())
    }
}

/// That every key whose recovery key is `recovery` is revoked, signed by that recovery key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revocation {
    pub recovery: EndpointId,
    /// When it was signed, in Unix seconds.
    pub issued: u64,
    /// The recovery key's signature, in hex.
    pub signature: String,
}

impl Revocation {
    pub fn sign(recovery: &SecretKey, issued: u64) -> Self {
        let mut revocation = Self {
            recovery: recovery.public(),
            issued,
            signature: String::new(),
        };
        revocation.signature = sign(recovery, &revocation.payload());
        revocation
    }

    fn payload(&self) -> Vec<u8> {
        let mut bytes = REVOCATION_DOMAIN.to_vec();
        bytes.extend(format!("{} {}", self.recovery, self.issued).as_bytes());
        bytes
    }

    /// Checks that its recovery key signed it, and that it isn't dated in the future at `now`.
    pub fn verify(&self, now: u64) -> Result<()> {
        verify(&self.recovery, &self.payload(), &self.signature)
            .map_err(|_| anyhow!("the revocation isn't signed by its recovery key"))?;
        ensure!(
            self.issued <= now.saturating_add(CLOCK_SKEW),
            "the revocation is dated in the future"
        );
        Ok(())
    }
}

fn sign(key: &SecretKey, payload: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&key.sign(payload).to_bytes())
}

/// Parses a grace period such as `30m`, `24h` or `7d` (`proofkin peers rotate-key --grace`):
/// from none (`0s`) up to [`MAX_GRACE`].
pub fn parse_grace(input: &str) -> std::result::Result<Duration, String> {
    let invalid = || "give a grace period from 0s to 30d (e.g. 30m, 24h, 7d)".to_owned();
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
        .filter(|n| *n <= MAX_GRACE.as_secs())
        .map(Duration::from_secs)
        .ok_or_else(invalid)
}

fn verify(key: &EndpointId, payload: &[u8], signature: &str) -> Result<()> {
    let bytes = HEXLOWER_PERMISSIVE
        .decode(signature.as_bytes())
        .map_err(|_| anyhow!("invalid signature"))?;
    let bytes: [u8; 64] = bytes.try_into().map_err(|_| anyhow!("invalid signature"))?;
    key.verify(payload, &Signature::from_bytes(&bytes))
        .map_err(|_| anyhow!("invalid signature"))
}

/// What one connection asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// The successor statements of the dialer's keys, oldest first: each one's old key is
    /// the one before's new key.
    Successors { chain: Vec<KeySuccessor> },
    /// Drop every key the revocation's recovery key recovers.
    Revoke { revocation: Revocation },
    /// The dialer dropped the receiver from its allowlist (`proofkin peers revoke`).
    Dropped,
}

/// The answer to a [`Request`]: what the receiver did, or why it refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub message: String,
}

impl Reply {
    /// What the peer did, or why it refused as an error.
    pub fn into_result(self) -> Result<String> {
        if self.ok {
            Ok(self.message)
        } else {
            Err(anyhow!(self.message))
        }
    }
}

/// Sends `request` to `addr` from `endpoint`, and gives the peer's answer; an error when it
/// couldn't be asked.
pub async fn ask(endpoint: &Endpoint, addr: EndpointAddr, request: &Request) -> Result<Reply> {
    let body = serde_json::to_vec(request)?;
    let conn = timeout(CONNECT_TIMEOUT, endpoint.connect(addr, ALPN))
        .await
        .context("timed out connecting")?
        .context("could not connect")?;
    let reply = timeout(CONNECT_TIMEOUT, async {
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(&body).await?;
        send.finish()?;
        anyhow::Ok(recv.read_to_end(MAX_MESSAGE).await?)
    })
    .await
    .context("timed out waiting for an answer");
    conn.close(0u32.into(), b"key exchange ended");
    serde_json::from_slice(&reply??)
        .map_err(|_| anyhow!("the peer doesn't take key statements (an older Proofkin?)"))
}

/// Sends `request` to each of `addrs` from a short-lived endpoint with the key `key`, through
/// `services` (a profile's own relays and lookup, see [`crate::network`]), and gives what
/// each peer did, or why it couldn't.
pub async fn tell(
    key: SecretKey,
    addrs: Vec<EndpointAddr>,
    request: &Request,
    services: &crate::network::NetworkServices,
) -> Result<Vec<(EndpointId, Result<String>)>> {
    let endpoint = crate::network::endpoint_builder(network_for(&addrs), services, None)?
        .secret_key(key)
        .bind()
        .await
        .context("starting a connection to peers")?;
    let mut answers = Vec::new();
    for addr in addrs {
        let id = addr.id;
        let answer = ask(&endpoint, addr, request).await;
        answers.push((id, answer.and_then(Reply::into_result)));
    }
    endpoint.close().await;
    Ok(answers)
}

/// Limits how many key requests one key may send a minute (any key may send them).
#[derive(Default)]
pub struct RateLimit(Mutex<HashMap<EndpointId, (Instant, u8)>>);

impl RateLimit {
    fn allows(&self, id: EndpointId, now: Instant) -> bool {
        let mut seen = self.0.lock().unwrap();
        if seen.len() >= MAX_RATE_PEERS && !seen.contains_key(&id) {
            seen.retain(|_, (start, _)| now.duration_since(*start) < RATE_WINDOW);
            if seen.len() >= MAX_RATE_PEERS {
                return false;
            }
        }
        let (start, count) = seen.entry(id).or_insert((now, 0));
        if now.duration_since(*start) >= RATE_WINDOW {
            (*start, *count) = (now, 0);
        }
        *count = count.saturating_add(1);
        *count <= REQUESTS_PER_WINDOW
    }
}

/// Answers the one request on `conn` with what `apply` makes of it, given the dialer's key
/// (on a blocking thread: it may change the saved allowlist).
pub(crate) async fn serve(
    conn: Connection,
    rate: &RateLimit,
    apply: impl FnOnce(EndpointId, Request) -> Result<String> + Send + 'static,
) {
    let from = conn.remote_id();
    if !rate.allows(from, Instant::now()) {
        conn.close(1u32.into(), b"key request rate limit");
        return;
    }
    let Ok(Ok((mut send, mut recv))) = timeout(IO_TIMEOUT, conn.accept_bi()).await else {
        conn.close(1u32.into(), b"no key request");
        return;
    };
    let request = match timeout(IO_TIMEOUT, recv.read_to_end(MAX_MESSAGE)).await {
        Ok(Ok(bytes)) => serde_json::from_slice::<Request>(&bytes).ok(),
        _ => None,
    };
    let result = match request {
        Some(request) => tokio::task::spawn_blocking(move || apply(from, request))
            .await
            .unwrap_or_else(|_| Err(anyhow!("could not apply the key request"))),
        None => Err(anyhow!("invalid key request")),
    };
    let reply = match result {
        Ok(message) => Reply { ok: true, message },
        Err(error) => Reply {
            ok: false,
            message: format!("{error:#}"),
        },
    };
    let _ = timeout(IO_TIMEOUT, async {
        send.write_all(&serde_json::to_vec(&reply)?).await?;
        send.finish()?;
        // Let the reply reach the dialer before closing its one-use connection.
        send.stopped().await?;
        anyhow::Ok(())
    })
    .await;
    conn.close(0u32.into(), b"key exchange ended");
}

/// Where a profile keeps the successor statements of its rotated keys, oldest first.
fn successors_path(profile: &Profile) -> PathBuf {
    profile.dir.join("key-successors.json")
}

/// The successor statements of `profile`'s rotated keys, oldest first; none before a rotation.
pub fn successors(profile: &Profile) -> Result<Vec<KeySuccessor>> {
    let path = successors_path(profile);
    match std::fs::read(&path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn save_successors(path: &Path, chain: &[KeySuccessor]) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(chain)?;
    bytes.push(b'\n');
    crate::store::write_atomic(path, &bytes)
}

/// Replaces `profile`'s identity key with a new one (`proofkin peers rotate-key`): saves the
/// successor statement the old key signs, the old key working on for `grace` where peers
/// move their trust, then the new key in its place. Gives the profile's statements, oldest
/// first, the new one last.
pub fn rotate(profile: &Profile, grace: Duration) -> Result<Vec<KeySuccessor>> {
    ensure!(
        profile.identity_file().is_none(),
        "this profile's identity comes from the file PROOFKIN_IDENTITY_FILE names: put a new \
         key in that file instead"
    );
    let old = profile.identity()?;
    let new = SecretKey::generate();
    let statement = KeySuccessor::sign(&old, new.public(), crate::runs::unix_now(), grace)?;
    let path = successors_path(profile);
    std::fs::create_dir_all(&profile.dir)
        .with_context(|| format!("creating {}", profile.dir.display()))?;
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut chain = successors(profile)?;
    // Statements for an identity this profile no longer has would break the chain.
    if chain.last().is_some_and(|last| last.new != old.public()) {
        chain.clear();
    }
    chain.push(statement);
    // Peers take at most MAX_CHAIN statements: the oldest go first.
    if chain.len() > MAX_CHAIN {
        chain.drain(..chain.len() - MAX_CHAIN);
    }
    save_successors(&path, &chain)?;
    if let Err(error) = profile.replace_identity(&new) {
        chain.pop();
        let _ = save_successors(&path, &chain);
        return Err(error.context("saving the new identity key"));
    }
    Ok(chain)
}

/// Where a profile keeps the public half of its recovery key.
fn recovery_path(profile: &Profile) -> PathBuf {
    profile.dir.join("recovery-key.pub")
}

/// `profile`'s recovery key, which its agent tells its peers, if it made one.
pub fn recovery_id(profile: &Profile) -> Result<Option<EndpointId>> {
    let path = recovery_path(profile);
    match std::fs::read_to_string(&path) {
        Ok(text) => text
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| anyhow!("{} doesn't hold a recovery key", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Makes `profile`'s recovery key (`proofkin peers recovery-key`): writes its secret half to
/// `out`, readable by this user alone, for its owner to keep offline, and keeps the public
/// half, which the agent tells its peers. A profile makes one recovery key only.
pub fn make_recovery_key(profile: &Profile, out: &Path) -> Result<EndpointId> {
    if let Some(recovery) = recovery_id(profile)? {
        bail!(
            "profile '{}' already has a recovery key ({recovery}); its peers know that one",
            profile.name
        );
    }
    ensure!(!out.exists(), "{} already exists", out.display());
    let key = SecretKey::generate();
    let secret = format!("{}\n", data_encoding::HEXLOWER.encode(&key.to_bytes()));
    crate::store::write_atomic_private(out, secret.as_bytes())
        .with_context(|| format!("writing the recovery key to {}", out.display()))?;
    std::fs::create_dir_all(&profile.dir)
        .with_context(|| format!("creating {}", profile.dir.display()))?;
    crate::store::write_atomic(
        &recovery_path(profile),
        format!("{}\n", key.public()).as_bytes(),
    )?;
    Ok(key.public())
}

/// Reads a recovery key's secret half, as [`make_recovery_key`] wrote it, from `path`.
pub fn read_recovery_key(path: &Path) -> Result<SecretKey> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the recovery key {}", path.display()))?;
    HEXLOWER_PERMISSIVE
        .decode(text.trim().as_bytes())
        .ok()
        .and_then(|key| <[u8; 32]>::try_from(key).ok())
        .map(|key| SecretKey::from_bytes(&key))
        .ok_or_else(|| anyhow!("{} doesn't hold a recovery key", path.display()))
}

/// The network a short-lived endpoint for `addrs` needs (see [`tell`]): addresses without a
/// relay come from peers on a network without one.
fn network_for(addrs: &[EndpointAddr]) -> Network {
    let local = !addrs.is_empty()
        && addrs
            .iter()
            .all(|a| a.relay_urls().next().is_none() && a.ip_addrs().next().is_some());
    if local {
        Network::Local
    } else {
        Network::Internet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_verify_only_with_the_key_that_signed_them() {
        let (old, new, other) = (
            SecretKey::generate(),
            SecretKey::generate(),
            SecretKey::generate(),
        );
        let now = 1_700_000_000;
        let statement = KeySuccessor::sign(&old, new.public(), now, DEFAULT_GRACE).unwrap();
        statement.verify(now).unwrap();
        assert_eq!(statement.grace_until, now + DEFAULT_GRACE.as_secs());
        // Signed by another key, or changed after signing: refused.
        let forged = KeySuccessor {
            signature: KeySuccessor::sign(&other, new.public(), now, DEFAULT_GRACE)
                .unwrap()
                .signature,
            ..statement.clone()
        };
        assert!(forged.verify(now).is_err());
        let longer = KeySuccessor {
            grace_until: statement.grace_until + 3600,
            ..statement.clone()
        };
        assert!(longer.verify(now).is_err());
        assert!(
            statement.verify(now - 2 * CLOCK_SKEW).is_err(),
            "from the future"
        );
        assert!(KeySuccessor::sign(&old, new.public(), now, MAX_GRACE * 2).is_err());

        let revocation = Revocation::sign(&old, now);
        revocation.verify(now).unwrap();
        let forged = Revocation {
            recovery: other.public(),
            ..revocation
        };
        assert!(forged.verify(now).is_err());
    }
}
