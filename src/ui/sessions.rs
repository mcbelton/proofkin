//! Per-start UI links and the per-tab sessions they can make.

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

use super::{ApiError, internal};
use crate::profile::Profile;
use crate::store::{FileLock, write_atomic_private};

const LIMIT: usize = 20;
const IDLE_NS: u128 = Duration::from_secs(7 * 24 * 60 * 60).as_nanos();
const SAVE_NS: u128 = Duration::from_secs(60 * 60).as_nanos();

#[derive(Deserialize, Serialize)]
struct Session {
    sha256: String,
    created_ns: u128,
    last_used_ns: u128,
}

struct Use {
    saved_ns: u128,
    at_ns: u128,
}

pub(super) struct Auth {
    link: String,
    path: PathBuf,
    // The file is authoritative for membership. Track unsaved uses for idle expiry and LRU.
    recent: Mutex<HashMap<String, Use>>,
}

impl Auth {
    pub(super) fn new(profile: &Profile, link: String) -> Arc<Self> {
        Arc::new(Self {
            link,
            path: path(profile),
            recent: Mutex::default(),
        })
    }

    fn create(&self) -> Result<String> {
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
        });
        write_atomic_private(&self.path, &serde_json::to_vec_pretty(&kept)?)?;
        Ok(token)
    }

    fn check(&self, hash: &str, record: bool) -> Result<bool> {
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
            if now.saturating_sub(last_used) >= IDLE_NS {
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

pub(super) async fn create(
    State(auth): State<Arc<Auth>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    // A session never mints another session; only this start's link does.
    if !bearer(&headers).is_some_and(|token| same_secret(token, &auth.link)) {
        return Err(unauthorized());
    }
    let token = tokio::task::spawn_blocking(move || auth.create())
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

/// The current link or a live session, as a bearer or in EventSource's query.
pub(super) async fn require_token(
    State(auth): State<Arc<Auth>>,
    Query(query): Query<TokenQuery>,
    headers: HeaderMap,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let tokens = [bearer(&headers), query.token.as_deref()];
    if tokens
        .into_iter()
        .flatten()
        .any(|token| same_secret(token, &auth.link))
    {
        return Ok(next.run(req).await);
    }
    for token in tokens
        .into_iter()
        .flatten()
        .filter(|token| token.len() == 64)
    {
        let hash = digest(token);
        if check(auth.clone(), hash.clone(), true).await? {
            return Ok(guard_stream(next.run(req).await, auth, hash));
        }
    }
    Err(unauthorized())
}

async fn check(auth: Arc<Auth>, hash: String, record: bool) -> Result<bool, ApiError> {
    tokio::task::spawn_blocking(move || auth.check(&hash, record))
        .await
        .map_err(internal)?
        .map_err(internal)
}

fn guard_stream(res: Response, auth: Arc<Auth>, hash: String) -> Response {
    if !res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value == "text/event-stream")
    {
        return res;
    }
    // Recheck before each event or keepalive so a signed-out tab's open streams end too.
    // Sending data to a tab isn't a use of its sign-in.
    let (parts, body) = res.into_parts();
    let stream = body.into_data_stream().take_while(move |_| {
        let (auth, hash) = (auth.clone(), hash.clone());
        async move { check(auth, hash, false).await.unwrap_or(false) }
    });
    Response::from_parts(parts, Body::from_stream(stream))
}
