//! Per-start UI links and the per-tab sessions they can make, and the sessions a GitHub
//! sign-in makes at an allowed host (see [`super::github_sign_in`]). Each session is a
//! signed-in device: listed, and revoked one by one or all but the caller's (#2622).

use std::collections::HashMap;
use std::hint::black_box;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::hosts::Access;
use super::{ApiError, AppState, Shared, github_sign_in, internal};
use crate::profile::Profile;
use crate::store::{FileLock, write_atomic_private};

const LIMIT: usize = 20;
const IDLE_NS: u128 = Duration::from_secs(7 * 24 * 60 * 60).as_nanos();
const SAVE_NS: u128 = Duration::from_secs(60 * 60).as_nanos();
/// A GitHub sign-in's session ends 12 hours after it began, used or not.
const GITHUB_NS: u128 = Duration::from_secs(12 * 60 * 60).as_nanos();

#[derive(Deserialize, Serialize)]
struct Session {
    sha256: String,
    created_ns: u128,
    last_used_ns: u128,
    /// Set for a session a GitHub sign-in made at an allowed host (see
    /// [`super::github_sign_in`]); none for one the link made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    github: Option<GithubSession>,
    /// What the device is, such as "Edge on Windows", from its browser's User-Agent when
    /// it signed in (see [`device_name`]); none if it didn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<String>,
}

/// Who a GitHub sign-in's session is for, and the host it opens.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct GithubSession {
    pub(super) login: String,
    pub(super) host: String,
}

/// The sessions a request may use, by the host it came through (see [`Access`]).
#[derive(Debug, Clone)]
enum Kind {
    Link,
    Github { host: String, accounts: Vec<String> },
}

impl Kind {
    fn opens(&self, entry: &Session, now: u128) -> bool {
        match (self, &entry.github) {
            (Kind::Link, None) => true,
            (Kind::Github { host, accounts }, Some(github)) => {
                github.host.eq_ignore_ascii_case(host)
                    && accounts
                        .iter()
                        .any(|login| login.eq_ignore_ascii_case(&github.login))
                    && now.saturating_sub(entry.created_ns) < GITHUB_NS
            }
            _ => false,
        }
    }
}

struct Use {
    saved_ns: u128,
    at_ns: u128,
}

pub(super) struct Auth {
    path: PathBuf,
    // The file is authoritative for membership. Track unsaved uses for idle expiry and LRU.
    recent: Mutex<HashMap<String, Use>>,
    /// Bumped whenever sessions end here, so open live streams check their sign-in at once
    /// rather than at their next chunk (see [`guard_stream`]).
    ended: watch::Sender<u64>,
}

impl Auth {
    pub(super) fn new(profile: &Profile) -> Arc<Self> {
        Arc::new(Self {
            path: path(profile),
            recent: Mutex::default(),
            ended: watch::Sender::new(0),
        })
    }

    /// A new session: the link's, or a GitHub sign-in's at an allowed host, for `device`.
    pub(super) fn create(
        &self,
        github: Option<GithubSession>,
        device: Option<String>,
    ) -> Result<String> {
        let mut recent = self.recent.lock().unwrap();
        let _lock = FileLock::acquire(&self.path)?;
        let mut kept = load(&self.path)?;
        let now = now_ns();
        kept.retain(|entry| now.saturating_sub(last_use(entry, &recent)) < IDLE_NS);
        let excess = kept.len().saturating_sub(LIMIT - 1);
        if excess != 0 {
            kept.sort_by_key(|entry| last_use(entry, &recent));
            kept.drain(..excess);
        }
        recent.retain(|hash, _| kept.iter().any(|entry| entry.sha256 == *hash));
        let token = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes());
        kept.push(Session {
            sha256: digest(&token),
            created_ns: now,
            last_used_ns: now,
            github,
            device,
        });
        write_atomic_private(&self.path, &serde_json::to_vec_pretty(&kept)?)?;
        Ok(token)
    }

    /// Ends the session `token` opens, if any.
    pub(super) fn remove(&self, token: &str) -> Result<()> {
        let hash = digest(token);
        self.end_where(|entry| same_secret(&hash, &entry.sha256))?;
        Ok(())
    }

    /// The GitHub account the session whose hash is `hash` signed in with: none for the
    /// link's, or a session that ended.
    fn github_login(&self, hash: &str) -> Result<Option<String>> {
        Ok(load(&self.path)?
            .into_iter()
            .find(|entry| same_secret(hash, &entry.sha256))
            .and_then(|entry| entry.github)
            .map(|github| github.login))
    }

    /// Ends every session `ends` picks, at once: their next request is refused, and their
    /// open live streams close. The names of the devices ended that [`Self::devices`] listed:
    /// an expired session it picks goes too, but isn't named.
    fn end_where(&self, ends: impl Fn(&Session) -> bool) -> Result<Vec<String>> {
        let mut recent = self.recent.lock().unwrap();
        let _lock = FileLock::acquire(&self.path)?;
        let (ended, left): (Vec<_>, Vec<_>) = load(&self.path)?.into_iter().partition(&ends);
        if ended.is_empty() {
            return Ok(Vec::new());
        }
        let now = now_ns();
        let names: Vec<String> = ended
            .iter()
            .filter(|entry| live(entry, &recent, now))
            .map(Session::name)
            .collect();
        for entry in &ended {
            recent.remove(&entry.sha256);
        }
        write_atomic_private(&self.path, &serde_json::to_vec_pretty(&left)?)?;
        drop(recent);
        self.ended
            .send_modify(|count| *count = count.wrapping_add(1));
        Ok(names)
    }

    /// The signed-in devices, the most recently seen first; `caller` (the hash of the
    /// requesting tab's session, if it used one) is marked as this device.
    fn devices(&self, caller: Option<&str>) -> Result<Vec<Device>> {
        let recent = self.recent.lock().unwrap();
        let now = now_ns();
        let mut kept: Vec<Session> = load(&self.path)?
            .into_iter()
            .filter(|entry| live(entry, &recent, now))
            .collect();
        kept.sort_by_key(|entry| std::cmp::Reverse(last_use(entry, &recent)));
        Ok(kept
            .iter()
            .map(|entry| Device {
                id: device_id(entry),
                name: entry.name(),
                first_seen_ms: ms(entry.created_ns),
                last_seen_ms: ms(last_use(entry, &recent)),
                signed_in: match &entry.github {
                    None => SignedIn::Link,
                    Some(github) => SignedIn::Github {
                        login: github.login.clone(),
                        host: github.host.clone(),
                    },
                },
                this_device: caller.is_some_and(|hash| same_secret(hash, &entry.sha256)),
            })
            .collect())
    }

    /// Ends device `id`'s session: its name, or none if no device has that id.
    fn revoke(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .end_where(|entry| device_id(entry) == id)?
            .into_iter()
            .next())
    }

    /// Ends every session but `keep`'s (a session's hash): the names of the devices ended.
    fn revoke_others(&self, keep: Option<&str>) -> Result<Vec<String>> {
        self.end_where(|entry| !keep.is_some_and(|hash| same_secret(hash, &entry.sha256)))
    }

    fn check(&self, hash: &str, record: bool, kind: &Kind) -> Result<bool> {
        let mut recent = self.recent.lock().unwrap();
        let mut lock = None;
        loop {
            let mut kept = load(&self.path)?;
            let mut found = None;
            for entry in &mut kept {
                if same_secret(hash, &entry.sha256) {
                    found = Some(entry);
                }
            }
            let Some(entry) = found else {
                return Ok(false);
            };
            let now = now_ns();
            let last_used = last_use(entry, &recent);
            if now.saturating_sub(last_used) >= IDLE_NS || !kind.opens(entry, now) {
                return Ok(false);
            }
            if record {
                if now.saturating_sub(entry.last_used_ns) >= SAVE_NS {
                    if lock.is_none() {
                        lock = Some(FileLock::acquire(&self.path)?);
                        // Reload under the lock: a concurrent sign-out must not be undone.
                        continue;
                    }
                    entry.last_used_ns = now;
                    write_atomic_private(&self.path, &serde_json::to_vec_pretty(&kept)?)?;
                    recent.remove(hash);
                } else {
                    recent.insert(
                        hash.to_owned(),
                        Use {
                            saved_ns: entry.last_used_ns,
                            at_ns: now.max(last_used),
                        },
                    );
                }
            }
            return Ok(true);
        }
    }
}

fn path(profile: &Profile) -> PathBuf {
    profile.dir.join("ui-sessions.json")
}

/// A signed-in device, as `GET /api/devices` lists it.
#[derive(Debug, Serialize)]
struct Device {
    /// Names the device to revoke; not a secret, and nothing signs in with it.
    id: String,
    name: String,
    first_seen_ms: u64,
    last_seen_ms: u64,
    signed_in: SignedIn,
    this_device: bool,
}

/// How a device signed in.
#[derive(Debug, Serialize)]
#[serde(tag = "with", rename_all = "lowercase")]
enum SignedIn {
    /// With the agent's link.
    Link,
    /// With GitHub, as `login`, at allowed host `host`.
    Github { login: String, host: String },
}

/// Shown for a device whose browser didn't say what it is.
const UNKNOWN_DEVICE: &str = "Unknown device";

impl Session {
    fn name(&self) -> String {
        self.device
            .clone()
            .unwrap_or_else(|| UNKNOWN_DEVICE.to_owned())
    }
}

/// A device's id: from its session's hash, which never leaves the agent, so the id opens
/// nothing.
fn device_id(entry: &Session) -> String {
    digest(&format!("device:{}", entry.sha256))[..16].to_owned()
}

fn ms(ns: u128) -> u64 {
    u64::try_from(ns / 1_000_000).unwrap_or(u64::MAX)
}

/// Whether `entry` still signs in somewhere: used in the last 7 days, and for a GitHub
/// sign-in, begun in the last 12 hours.
fn live(entry: &Session, recent: &HashMap<String, Use>, now: u128) -> bool {
    now.saturating_sub(last_use(entry, recent)) < IDLE_NS
        && (entry.github.is_none() || now.saturating_sub(entry.created_ns) < GITHUB_NS)
}

/// What a browser's User-Agent says the device is, such as "Edge on Windows", in our own
/// words only: the header is the device's to write, so none of its text is kept or shown.
pub(super) fn device_name(headers: &HeaderMap) -> Option<String> {
    let agent = headers.get(header::USER_AGENT)?.to_str().ok()?;
    let has = |word: &str| agent.contains(word);
    let browser = if has("Edg/") || has("EdgA/") || has("EdgiOS/") {
        Some("Edge")
    } else if has("OPR/") || has("Opera") {
        Some("Opera")
    } else if has("Firefox/") || has("FxiOS/") {
        Some("Firefox")
    } else if has("Chrome/") || has("CriOS/") {
        Some("Chrome")
    } else if has("Safari/") {
        Some("Safari")
    } else {
        None
    };
    let system = if has("iPhone") {
        Some("iPhone")
    } else if has("iPad") {
        Some("iPad")
    } else if has("Android") {
        Some("Android")
    } else if has("CrOS") {
        Some("ChromeOS")
    } else if has("Windows") {
        Some("Windows")
    } else if has("Macintosh") || has("Mac OS X") {
        Some("macOS")
    } else if has("Linux") {
        Some("Linux")
    } else {
        None
    };
    match (browser, system) {
        (Some(browser), Some(system)) => Some(format!("{browser} on {system}")),
        (Some(one), None) | (None, Some(one)) => Some(one.to_owned()),
        (None, None) => None,
    }
}

fn load(path: &Path) -> Result<Vec<Session>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
    }
}

/// Forgets a profile's tab sign-ins, whether its agent is running or not.
pub fn sign_out_sessions(profile: &Profile) -> Result<usize> {
    let path = path(profile);
    let _lock = FileLock::acquire(&path)?;
    let count = load(&path)?.len();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(count),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(0),
        Err(err) => Err(err).with_context(|| format!("removing {}", path.display())),
    }
}

fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn last_use(entry: &Session, recent: &HashMap<String, Use>) -> u128 {
    recent
        .get(&entry.sha256)
        .filter(|used| used.saved_ns == entry.last_used_ns)
        .map_or(entry.last_used_ns, |used| used.at_ns)
}

fn digest(token: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(token.as_bytes()))
}

/// The lengths are public; compare every byte of equally long secrets.
fn same_secret(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0, |diff, (left, right)| black_box(diff | (left ^ right)))
            == 0
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
}

fn unauthorized() -> ApiError {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "missing or wrong access token" })),
    )
}

/// The sessions a request through `host` may use, or why nothing opens the web UI there.
fn kind_at(s: &Shared, host: &str) -> Result<Kind, ApiError> {
    match s.access(host) {
        Access::Link => Ok(Kind::Link),
        Access::Github { host, accounts, .. } => Ok(Kind::Github { host, accounts }),
        Access::NoClientId { host } => Err(github_sign_in::no_client_id(s, &host)),
    }
}

pub(super) async fn create(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    // At a host that needs a GitHub sign-in the link alone opens nothing.
    if let Kind::Github { host, .. } = kind_at(&s, super::host_in(&headers))? {
        return Err(github_sign_in::needed(&host));
    }
    // A session never mints another session; only this start's link does.
    if !bearer(&headers).is_some_and(|token| same_secret(token, &s.token)) {
        return Err(unauthorized());
    }
    let auth = s.auth.clone();
    let device = device_name(&headers);
    let token = tokio::task::spawn_blocking(move || auth.create(None, device))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "session": token })),
    ))
}

#[derive(Deserialize)]
pub(super) struct TokenQuery {
    token: Option<String>,
}

/// The hash of the session a request signed in with, which [`require_token`] adds to it; a
/// request with the agent's link has none.
#[derive(Clone)]
pub(super) struct Caller {
    hash: String,
    pub(super) local: bool,
}

/// The GitHub account a request signed in with, through a GitHub sign-in's session at an
/// allowed host, by the `caller` it carries (see [`Caller`]): none for the agent's link, or a
/// session the link made.
pub(super) async fn github_login_of(
    s: &Shared,
    caller: Option<Caller>,
) -> Result<Option<String>, ApiError> {
    let Some(Caller { hash, .. }) = caller else {
        return Ok(None);
    };
    let auth = s.auth.clone();
    tokio::task::spawn_blocking(move || auth.github_login(&hash))
        .await
        .map_err(internal)?
        .map_err(internal)
}

/// The current link or a live session, as a bearer or in EventSource's query. At an allowed
/// host that needs a GitHub sign-in, only a live session from one there by an account the
/// profile still allows.
pub(super) async fn require_token(
    State(s): State<AppState>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let host = super::host_of(&req).to_owned();
    let kind = kind_at(&s, &host)?;
    let tokens = [bearer(&headers), query.token.as_deref()];
    if matches!(kind, Kind::Link)
        && tokens
            .into_iter()
            .flatten()
            .any(|token| same_secret(token, &s.token))
    {
        return Ok(next.run(req).await);
    }
    for token in tokens
        .into_iter()
        .flatten()
        .filter(|token| token.len() == 64)
    {
        let hash = digest(token);
        if check(s.auth.clone(), hash.clone(), true, kind.clone()).await? {
            let local = super::is_local_request(&s, &req);
            req.extensions_mut().insert(Caller {
                hash: hash.clone(),
                local,
            });
            return Ok(guard_stream(next.run(req).await, s, host, hash));
        }
    }
    Err(match kind {
        Kind::Github { host, .. } => github_sign_in::needed(&host),
        Kind::Link => unauthorized(),
    })
}

async fn check(auth: Arc<Auth>, hash: String, record: bool, kind: Kind) -> Result<bool, ApiError> {
    tokio::task::spawn_blocking(move || auth.check(&hash, record, &kind))
        .await
        .map_err(internal)?
        .map_err(internal)
}

fn guard_stream(res: Response, s: AppState, host: String, hash: String) -> Response {
    // Recheck before each chunk (the opening, an event or a keepalive) so a signed-out tab's
    // open streams end too, as do a GitHub sign-in's when it ends or its account or host is
    // no longer allowed, and at once when a session ends here, as on Revoke. Sending data to
    // a tab isn't a use of its sign-in.
    let ended = s.auth.ended.subscribe();
    while_signed_in(res, ended, move || {
        let (s, host, hash) = (s.clone(), host.clone(), hash.clone());
        async move {
            let Ok(kind) = kind_at(&s, &host) else {
                return false;
            };
            check(s.auth.clone(), hash, false, kind)
                .await
                .unwrap_or(false)
        }
    })
}

/// A live stream's chunks while `signed_in` says so, asked before each one, the first
/// included, and each time `ended` changes: a stream whose sign-in has ended sends nothing
/// more, not even its opening, and closes. Any other response as it is.
fn while_signed_in<F, Fut>(res: Response, mut ended: watch::Receiver<u64>, signed_in: F) -> Response
where
    F: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = bool> + Send + 'static,
{
    if !res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value == "text/event-stream")
    {
        return res;
    }
    let (parts, body) = res.into_parts();
    ended.mark_unchanged();
    let chunks = body.into_data_stream();
    let stream = futures_util::stream::unfold(
        (chunks, ended, signed_in, true),
        |(mut chunks, mut ended, signed_in, mut watching)| async move {
            loop {
                tokio::select! {
                    chunk = chunks.next() => {
                        let chunk = chunk?;
                        if !signed_in().await {
                            return None;
                        }
                        return Some((chunk, (chunks, ended, signed_in, watching)));
                    }
                    changed = ended.changed(), if watching => {
                        if changed.is_err() {
                            watching = false;
                        } else if !signed_in().await {
                            return None;
                        }
                    }
                }
            }
        },
    );
    Response::from_parts(parts, Body::from_stream(stream))
}

/// `GET /api/devices`: each device signed in to the web UI, its name, when it was first and
/// last seen, how it signed in, and which one asks.
pub(super) async fn devices(
    State(s): State<AppState>,
    caller: Option<Extension<Caller>>,
) -> Result<impl IntoResponse, ApiError> {
    let auth = s.auth.clone();
    let caller = caller.map(|Extension(caller)| caller.hash);
    let devices = tokio::task::spawn_blocking(move || auth.devices(caller.as_deref()))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "devices": devices })),
    ))
}

/// `DELETE /api/devices/{id}`: signs device `id` out at once. Its next request is refused,
/// and its open live streams close.
pub(super) async fn revoke(
    State(s): State<AppState>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, ApiError> {
    let auth = s.auth.clone();
    let ended = tokio::task::spawn_blocking(move || auth.revoke(&id))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    let Some(name) = ended else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "This device isn't signed in any more." })),
        ));
    };
    s.system("info", format!("Web UI: signed out {name}"));
    Ok(Json(json!({ "revoked": 1 })))
}

/// `POST /api/devices/revoke-others`: signs out every device but the one asking, which stays
/// signed in. With the agent's link, which is no device's, every device.
pub(super) async fn revoke_others(
    State(s): State<AppState>,
    caller: Option<Extension<Caller>>,
) -> Result<Json<Value>, ApiError> {
    let auth = s.auth.clone();
    let keep = caller.map(|Extension(caller)| caller.hash);
    let ended = tokio::task::spawn_blocking(move || auth.revoke_others(keep.as_deref()))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    if !ended.is_empty() {
        s.system(
            "info",
            format!(
                "Web UI: signed out {} other device(s): {}",
                ended.len(),
                ended.join(", ")
            ),
        );
    }
    Ok(Json(json!({ "revoked": ended.len() })))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::response::sse::Event;

    use super::*;

    fn github(login: &str, host: &str) -> Option<GithubSession> {
        Some(GithubSession {
            login: login.into(),
            host: host.into(),
        })
    }

    #[test]
    fn a_github_session_opens_only_its_host_for_an_allowed_account_and_for_twelve_hours() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let auth = Auth::new(&profile);
        let tunnel = "abc123-7420.usw2.devtunnels.ms";
        let at_tunnel = |accounts: &[&str]| Kind::Github {
            host: tunnel.to_ascii_uppercase(),
            accounts: accounts.iter().map(ToString::to_string).collect(),
        };
        let link = auth.create(None, None).unwrap();
        let alice = auth.create(github("alice", tunnel), None).unwrap();
        let other_host = auth
            .create(github("alice", "box.example.com"), None)
            .unwrap();
        let opens = |token: &str, kind: &Kind| auth.check(&digest(token), true, kind).unwrap();

        assert!(opens(&alice, &at_tunnel(&["Alice", "bob"])));
        assert!(
            !opens(&alice, &at_tunnel(&["bob"])),
            "an account no longer allowed"
        );
        assert!(!opens(&alice, &Kind::Link), "a GitHub session at loopback");
        assert!(
            !opens(&other_host, &at_tunnel(&["alice"])),
            "another host's"
        );
        assert!(!opens(&link, &at_tunnel(&["alice"])), "the link's session");
        assert!(opens(&link, &Kind::Link));

        // 12 hours after it began it ends, even if used since.
        let mut saved = load(&auth.path).unwrap();
        let now = now_ns();
        for (entry, age_hours) in saved.iter_mut().zip([13u64, 11, 0]) {
            entry.created_ns = now - Duration::from_secs(age_hours * 3600).as_nanos();
            entry.last_used_ns = now;
        }
        write_atomic_private(&auth.path, &serde_json::to_vec(&saved).unwrap()).unwrap();
        auth.recent.lock().unwrap().clear();
        assert!(
            opens(&link, &Kind::Link),
            "a link's session lasts while used"
        );
        assert!(opens(&alice, &at_tunnel(&["alice"])), "11 hours old");
        saved[1].created_ns = now - Duration::from_secs(12 * 3600 + 1).as_nanos();
        write_atomic_private(&auth.path, &serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(!opens(&alice, &at_tunnel(&["alice"])), "12 hours old");
    }

    /// A GitHub sign-in is listed with its account and host (#2622), until its 12 hours are up;
    /// Revoke all others then ends it without naming it, as the list no longer shows it.
    #[test]
    fn the_devices_list_says_which_github_account_signed_in_where_until_it_ends() {
        let home = tempfile::tempdir().unwrap();
        let profile = Profile::open_in(home.path(), "boss").unwrap();
        let auth = Auth::new(&profile);
        let tunnel = "abc123-7420.usw2.devtunnels.ms";
        let phone = Some("Chrome on Android".to_owned());
        let alice = auth.create(github("alice", tunnel), phone).unwrap();
        let listed = || serde_json::to_value(auth.devices(Some(&digest(&alice))).unwrap()).unwrap();
        let devices = listed();
        assert_eq!(devices.as_array().unwrap().len(), 1);
        assert_eq!(devices[0]["name"], "Chrome on Android");
        assert_eq!(devices[0]["this_device"], true);
        assert_eq!(
            devices[0]["signed_in"],
            json!({ "with": "github", "login": "alice", "host": tunnel })
        );

        let mut saved = load(&auth.path).unwrap();
        saved[0].created_ns = now_ns() - GITHUB_NS;
        write_atomic_private(&auth.path, &serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(listed(), json!([]), "a GitHub sign-in 12 hours old is gone");

        // Revoke all others names only the devices the list showed, and ends the expired
        // sessions too.
        auth.create(None, Some("Edge on Windows".to_owned()))
            .unwrap();
        let this = auth.create(None, None).unwrap();
        let ended = auth.revoke_others(Some(&digest(&this))).unwrap();
        assert_eq!(ended, ["Edge on Windows"], "not the expired GitHub sign-in");
        let left = load(&auth.path).unwrap();
        assert_eq!(left.len(), 1, "the expired one is ended too");
        assert!(same_secret(&digest(&this), &left[0].sha256));
    }

    /// The first chunk of `res`'s body, or `None` if it ends first; within a second.
    async fn first_chunk(res: Response) -> Option<String> {
        let mut body = res.into_body().into_data_stream();
        let chunk = tokio::time::timeout(Duration::from_secs(1), body.next())
            .await
            .expect("the stream sent a chunk or ended within a second");
        chunk.map(|chunk| String::from_utf8(chunk.unwrap().to_vec()).unwrap())
    }

    /// The guard checks the sign-in before a live stream's first chunk too: a tab still
    /// signed in gets the opening at once, with no event sent; a stream whose session has
    /// ended sends nothing, not even the opening (#1000).
    #[tokio::test]
    async fn a_stream_whose_session_has_ended_sends_nothing_not_even_its_opening() {
        let stream = || {
            let no_events = futures_util::stream::pending::<Result<Event, Infallible>>();
            super::super::live_stream(no_events).into_response()
        };
        let quiet = || watch::channel(0).1;
        assert_eq!(
            first_chunk(while_signed_in(stream(), quiet(), || async { true })).await,
            Some(": open\nretry: 3000\n\n".to_owned())
        );
        assert_eq!(
            first_chunk(while_signed_in(stream(), quiet(), || async { false })).await,
            None
        );
    }
}
