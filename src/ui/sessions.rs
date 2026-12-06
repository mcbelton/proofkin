//! Per-start UI links and the per-tab sessions they can make, and the sessions a GitHub
//! sign-in makes at an allowed host (see [`super::github_sign_in`]).

use std::collections::HashMap;
use std::hint::black_box;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use axum::Json;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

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
}

impl Auth {
    pub(super) fn new(profile: &Profile) -> Arc<Self> {
        Arc::new(Self {
            path: path(profile),
            recent: Mutex::default(),
        })
    }

    /// A new session: the link's, or a GitHub sign-in's at an allowed host.
    pub(super) fn create(&self, github: Option<GithubSession>) -> Result<String> {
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
        });
        write_atomic_private(&self.path, &serde_json::to_vec_pretty(&kept)?)?;
        Ok(token)
    }

    /// Ends the session `token` opens, if any.
    pub(super) fn remove(&self, token: &str) -> Result<()> {
        let mut recent = self.recent.lock().unwrap();
        let _lock = FileLock::acquire(&self.path)?;
        let mut kept = load(&self.path)?;
        let hash = digest(token);
        let before = kept.len();
        kept.retain(|entry| !same_secret(&hash, &entry.sha256));
        recent.remove(&hash);
        if kept.len() != before {
            write_atomic_private(&self.path, &serde_json::to_vec_pretty(&kept)?)?;
        }
        Ok(())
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
    let token = tokio::task::spawn_blocking(move || auth.create(None))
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

/// The current link or a live session, as a bearer or in EventSource's query. At an allowed
/// host that needs a GitHub sign-in, only a live session from one there by an account the
/// profile still allows.
pub(super) async fn require_token(
    State(s): State<AppState>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
    req: Request,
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
    // no longer allowed. Sending data to a tab isn't a use of its sign-in.
    while_signed_in(res, move || {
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
/// included: a stream whose sign-in has ended sends nothing more, not even its opening.
/// Any other response as it is.
fn while_signed_in<F, Fut>(res: Response, signed_in: F) -> Response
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
    let stream = body.into_data_stream().take_while(move |_| signed_in());
    Response::from_parts(parts, Body::from_stream(stream))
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
        let link = auth.create(None).unwrap();
        let alice = auth.create(github("alice", tunnel)).unwrap();
        let other_host = auth.create(github("alice", "box.example.com")).unwrap();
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
        assert_eq!(
            first_chunk(while_signed_in(stream(), || async { true })).await,
            Some(": open\nretry: 3000\n\n".to_owned())
        );
        assert_eq!(
            first_chunk(while_signed_in(stream(), || async { false })).await,
            None
        );
    }
}
