//! The GitHub sign-in a tab needs at an allowed host that isn't this computer (see
//! [`super::hosts`]): GitHub's OAuth device flow with the profile's client ID. The agent asks
//! GitHub for a code, the page shows it with a link to github.com/login/device, and the agent
//! polls GitHub, respecting its interval and `slow_down`. With the token it reads the
//! account's login (`GET /user`, which needs no scope), then drops the token: it is never
//! saved, logged or sent to the page. Only an account the profile allows (see
//! [`super::hosts::accounts`]) gets a session (see [`super::sessions`]); any other is refused
//! and named in the feed, and each refusal makes the next sign-in wait longer.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::hosts::{Access, parse_login};
use super::sessions::GithubSession;
use super::{ApiError, AppState, Shared, bad_request, host_in, internal};
use crate::workiq::account::encode;

/// Test-only settings that point the sign-in at a fake GitHub (its device flow) and a fake
/// GitHub API (`/user`). They take only an address on this machine.
pub const TEST_GITHUB_URL: &str = "PROOFKIN_TEST_GITHUB_URL";
pub const TEST_GITHUB_API_URL: &str = "PROOFKIN_TEST_GITHUB_API_URL";

const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_INTERVAL: u64 = 5;
const DEFAULT_LIFETIME: u64 = 15 * 60;
/// What GitHub adds to the interval with `slow_down`, when it doesn't say the new one.
const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
/// Sign-ins that may wait for their codes at once.
const MAX_WAITING: usize = 5;
/// How long the first refusal makes the next sign-in wait; each one more doubles it.
const FIRST_WAIT: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
/// How long a finished sign-in waits for its page to fetch how it ended.
const KEPT: Duration = Duration::from_secs(5 * 60);
const EXPIRED: &str = "The code expired before it was entered: sign in again.";

/// Where GitHub's device flow and API are; tests point them at fakes.
struct Endpoints {
    device_code: String,
    token: String,
    user: String,
}

impl Endpoints {
    fn configured() -> anyhow::Result<Self> {
        let base = |var: &str, real: &str| match crate::workiq::setting(var) {
            Some(value) => crate::workiq::loopback_base(var, &value),
            None => Ok(real.to_owned()),
        };
        let web = base(TEST_GITHUB_URL, "https://github.com")?;
        let api = base(TEST_GITHUB_API_URL, "https://api.github.com")?;
        Ok(Self {
            device_code: format!("{web}/login/device/code"),
            token: format!("{web}/login/oauth/access_token"),
            user: format!("{api}/user"),
        })
    }
}

/// The GitHub sign-ins that wait for their codes or for their pages to fetch how they ended,
/// and how long refusals make new ones wait.
#[derive(Default)]
pub(super) struct SignIns {
    /// By the SHA-256 of their IDs: only the page that started one holds its ID.
    flows: Mutex<HashMap<String, Flow>>,
    refusals: Mutex<Refusals>,
}

struct Flow {
    /// The host it started at: only a tab there may fetch it.
    host: String,
    state: FlowState,
    /// When it is forgotten.
    until: Instant,
}

enum FlowState {
    Waiting,
    SignedIn { session: String, login: String },
    Failed { status: StatusCode, error: String },
}

#[derive(Default)]
struct Refusals {
    count: u32,
    until: Option<Instant>,
}

impl Refusals {
    /// How long new sign-ins must still wait.
    fn wait(&self, now: Instant) -> Option<Duration> {
        self.until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|wait| !wait.is_zero())
    }

    /// One more refused account: how long new sign-ins wait now.
    fn refused(&mut self, now: Instant) -> Duration {
        self.count = self.count.saturating_add(1);
        let wait = FIRST_WAIT
            .saturating_mul(1 << (self.count - 1).min(10))
            .min(LONGEST_WAIT);
        self.until = Some(now + wait);
        wait
    }
}

impl SignIns {
    /// Refuses a new sign-in while refusals make sign-ins wait, or while too many wait for
    /// their codes.
    fn may_start(&self) -> Result<(), ApiError> {
        let now = Instant::now();
        if let Some(wait) = self.refusals.lock().unwrap().wait(now) {
            return Err(too_many(format!(
                "A GitHub account was refused here: try again in {} seconds.",
                wait.as_secs().max(1)
            )));
        }
        let mut flows = self.flows.lock().unwrap();
        flows.retain(|_, flow| flow.until > now);
        let waiting = flows
            .values()
            .filter(|flow| matches!(flow.state, FlowState::Waiting))
            .count();
        if waiting >= MAX_WAITING {
            return Err(too_many(
                "Too many GitHub sign-ins are waiting for their codes here: finish or cancel \
                 one, or try again in a few minutes."
                    .to_owned(),
            ));
        }
        Ok(())
    }

    fn waiting(&self, key: &str) -> bool {
        self.flows
            .lock()
            .unwrap()
            .get(key)
            .is_some_and(|flow| matches!(flow.state, FlowState::Waiting))
    }

    /// How a waiting sign-in ended, kept for its page to fetch.
    fn finish(&self, key: &str, state: FlowState) {
        let mut flows = self.flows.lock().unwrap();
        if let Some(flow) = flows.get_mut(key)
            && matches!(flow.state, FlowState::Waiting)
        {
            flow.state = state;
            flow.until = Instant::now() + KEPT;
        }
    }
}

fn too_many(error: String) -> ApiError {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({ "error": error })),
    )
}

fn digest(flow: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(flow.as_bytes()))
}

/// Why nothing opens the web UI at `host` yet: the profile has no GitHub client ID.
pub(super) fn no_client_id(s: &Shared, host: &str) -> ApiError {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": no_client_id_text(s, host), "github": true })),
    )
}

fn no_client_id_text(s: &Shared, host: &str) -> String {
    let name = &s.info.profile.name;
    format!(
        "The web UI at {host} needs a GitHub sign-in, and profile '{name}' has no GitHub client \
         ID for it yet. On the agent's computer, register a GitHub OAuth app with Enable Device \
         Flow checked (https://github.com/settings/applications/new), then run: proofkin ui \
         github-app <CLIENT_ID> --profile {name}. Or let this host take the agent's link \
         alone: proofkin ui hosts add {host} --no-github-sign-in --profile {name}"
    )
}

/// The link alone doesn't open the web UI at `host`: a tab there signs in with GitHub.
pub(super) fn needed(host: &str) -> ApiError {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({
            "error": format!(
                "At {host}, sign in with GitHub: the agent's link alone doesn't open the web UI here."
            ),
            "github": true,
        })),
    )
}

/// `GET /api/sign-in`: how a tab signs in at this address, with the link or with GitHub (and
/// why it can't yet).
pub(super) async fn method(State(s): State<AppState>, headers: HeaderMap) -> Json<Value> {
    Json(match s.access(host_in(&headers)) {
        Access::Link => json!({ "github": false }),
        Access::Github { .. } => json!({ "github": true }),
        Access::NoClientId { host } => {
            json!({ "github": true, "error": no_client_id_text(&s, &host) })
        }
    })
}

/// `POST /api/sign-in/github`: asks GitHub for a code for this tab to enter at GitHub, and
/// waits for it in the background.
pub(super) async fn start(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let (host, client_id) = match s.access(host_in(&headers)) {
        Access::Github {
            host, client_id, ..
        } => (host, client_id),
        Access::NoClientId { host } => return Err(no_client_id(&s, &host)),
        Access::Link => {
            return Err(bad_request(
                "This address doesn't use a GitHub sign-in: open the agent's link to sign in.",
            ));
        }
    };
    s.github_sign_ins.may_start()?;
    let device = super::sessions::device_name(&headers);
    let endpoints = Endpoints::configured().map_err(internal)?;
    let http = crate::workiq::client::http_client(REQUEST_TIMEOUT).map_err(internal)?;
    let code = request_code(&http, &endpoints, &client_id)
        .await
        .map_err(|error| (StatusCode::BAD_GATEWAY, Json(json!({ "error": error }))))?;
    let flow = data_encoding::HEXLOWER.encode(&iroh::SecretKey::generate().to_bytes());
    let key = digest(&flow);
    s.github_sign_ins.flows.lock().unwrap().insert(
        key.clone(),
        Flow {
            host: host.clone(),
            state: FlowState::Waiting,
            until: Instant::now() + code.lifetime + KEPT,
        },
    );
    let reply = json!({
        "flow": flow,
        "user_code": code.user_code,
        "verification_uri": code.verification_uri,
        "expires_in": code.lifetime.as_secs(),
        "interval": code.interval.as_secs(),
    });
    tokio::spawn(async move {
        let state = match wait_for_token(&s, &key, &http, &endpoints, &client_id, &code).await {
            Ok(Some(token)) => match who(&http, &endpoints, token).await {
                Ok(login) => admit(&s, &host, login, device).await,
                Err(error) => failed(error),
            },
            Ok(None) => return,
            Err(error) => failed(error),
        };
        s.github_sign_ins.finish(&key, state);
    });
    Ok(Json(reply))
}

/// `GET /api/sign-in/github/{flow}`: whether the sign-in still waits, or how it ended (once:
/// a session for an allowed account).
pub(super) async fn poll(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(flow): Path<String>,
) -> Result<Response, ApiError> {
    let key = digest(&flow);
    let ended = {
        let mut flows = s.github_sign_ins.flows.lock().unwrap();
        let waiting = flows
            .get(&key)
            .filter(|flow| flow.host.eq_ignore_ascii_case(host_in(&headers)))
            .map(|flow| matches!(flow.state, FlowState::Waiting));
        match waiting {
            Some(true) => return Ok(Json(json!({ "state": "waiting" })).into_response()),
            Some(false) => flows.remove(&key).map(|flow| flow.state),
            None => None,
        }
    };
    match ended {
        Some(FlowState::SignedIn { session, login }) => Ok((
            [(header::CACHE_CONTROL, "no-store")],
            Json(json!({ "state": "signed-in", "session": session, "login": login })),
        )
            .into_response()),
        Some(FlowState::Failed { status, error }) => Err((status, Json(json!({ "error": error })))),
        Some(FlowState::Waiting) | None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "This sign-in isn't waiting any more: sign in again." })),
        )),
    }
}

/// `DELETE /api/sign-in/github/{flow}`: the tab stopped waiting; so does the agent.
pub(super) async fn cancel(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(flow): Path<String>,
) -> Json<Value> {
    let key = digest(&flow);
    let mut flows = s.github_sign_ins.flows.lock().unwrap();
    if flows
        .get(&key)
        .is_some_and(|flow| flow.host.eq_ignore_ascii_case(host_in(&headers)))
    {
        flows.remove(&key);
    }
    Json(json!({ "cancelled": true }))
}

fn failed(error: String) -> FlowState {
    FlowState::Failed {
        status: StatusCode::BAD_REQUEST,
        error,
    }
}

struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_uri: String,
    interval: Duration,
    lifetime: Duration,
}

async fn request_code(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    client_id: &str,
) -> Result<DeviceCode, String> {
    let (status, body) =
        post_form(http, &endpoints.device_code, &[("client_id", client_id)]).await?;
    if body.get("error").is_some() || !status.is_success() {
        return Err(explain(&body));
    }
    let text = |name: &str| {
        body.get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let (Some(device_code), Some(user_code), Some(verification_uri)) = (
        text("device_code"),
        text("user_code"),
        text("verification_uri").filter(|uri| uri.starts_with("https://")),
    ) else {
        return Err("GitHub's answer has no code to enter, or no address to enter it at.".into());
    };
    let number = |name: &str| {
        body.get(name)
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
    };
    Ok(DeviceCode {
        device_code,
        user_code,
        verification_uri,
        interval: Duration::from_secs(number("interval").unwrap_or(DEFAULT_INTERVAL).max(1)),
        lifetime: Duration::from_secs(
            number("expires_in")
                .unwrap_or(DEFAULT_LIFETIME)
                .min(DEFAULT_LIFETIME),
        ),
    })
}

/// Polls GitHub until the code is entered: the token, or none if the tab stopped waiting.
async fn wait_for_token(
    s: &Shared,
    key: &str,
    http: &reqwest::Client,
    endpoints: &Endpoints,
    client_id: &str,
    code: &DeviceCode,
) -> Result<Option<String>, String> {
    let deadline = Instant::now() + code.lifetime;
    let mut interval = code.interval;
    loop {
        tokio::time::sleep(interval).await;
        if !s.github_sign_ins.waiting(key) {
            return Ok(None);
        }
        if Instant::now() >= deadline {
            return Err(EXPIRED.into());
        }
        let fields = [
            ("client_id", client_id),
            ("device_code", code.device_code.as_str()),
            ("grant_type", DEVICE_GRANT),
        ];
        let (_, body) = post_form(http, &endpoints.token, &fields).await?;
        if let Some(token) = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
        {
            return Ok(Some(token.to_owned()));
        }
        match body.get("error").and_then(Value::as_str) {
            Some("authorization_pending") => {}
            Some("slow_down") => {
                let asked = body
                    .get("interval")
                    .and_then(Value::as_u64)
                    .map(Duration::from_secs);
                interval = asked
                    .filter(|asked| *asked > interval)
                    .unwrap_or(interval + SLOW_DOWN_STEP);
            }
            _ => return Err(explain(&body)),
        }
    }
}

/// The login of the GitHub account `token` belongs to. The token goes no further.
async fn who(
    http: &reqwest::Client,
    endpoints: &Endpoints,
    token: String,
) -> Result<String, String> {
    let sent = http
        .get(&endpoints.user)
        .bearer_auth(&token)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "proofkin")
        .send()
        .await;
    drop(token);
    let response =
        sent.map_err(|e| format!("Couldn't ask GitHub who signed in: {}", e.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("GitHub didn't say who signed in ({status})."));
    }
    let text = response
        .text()
        .await
        .map_err(|e| format!("Couldn't read GitHub's answer: {}", e.without_url()))?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|body| parse_login(body.get("login")?.as_str()?).ok())
        .ok_or_else(|| "GitHub's answer doesn't name the account that signed in.".to_owned())
}

/// A session for `login` at `host` on `device` if the profile allows the account; otherwise
/// the refusal, named in the feed, and new sign-ins wait longer.
async fn admit(s: &AppState, host: &str, login: String, device: Option<String>) -> FlowState {
    // As the profile says now: an account the owner just allowed or removed counts.
    s.refresh_ui_hosts();
    let accounts = match s.access(host) {
        Access::Github { accounts, .. } if s.ui_host_allowed(host) => accounts,
        _ => return failed(format!("The web UI no longer answers at {host}.")),
    };
    let name = &s.info.profile.name;
    if !accounts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(&login))
    {
        let wait = s
            .github_sign_ins
            .refusals
            .lock()
            .unwrap()
            .refused(Instant::now());
        s.system(
            "warn",
            format!(
                "GitHub account @{login} tried to sign in to the web UI at {host} and was refused: \
                 profile '{name}' doesn't allow it. New sign-ins there wait {} seconds. To let it \
                 in: proofkin ui github-users add {login} --profile {name}",
                wait.as_secs()
            ),
        );
        return FlowState::Failed {
            status: StatusCode::FORBIDDEN,
            error: format!(
                "GitHub account @{login} may not use this agent's web UI. Sign in to GitHub as \
                 an account its owner allows, and try again."
            ),
        };
    }
    let auth = s.auth.clone();
    let session = GithubSession {
        login: login.clone(),
        host: host.to_owned(),
    };
    match tokio::task::spawn_blocking(move || auth.create(Some(session), device)).await {
        Ok(Ok(session)) => {
            *s.github_sign_ins.refusals.lock().unwrap() = Refusals::default();
            s.system(
                "info",
                format!("@{login} signed in to the web UI with GitHub at {host}"),
            );
            FlowState::SignedIn { session, login }
        }
        Ok(Err(error)) => FlowState::Failed {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: format!("Couldn't start the session: {error:#}"),
        },
        Err(error) => FlowState::Failed {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            error: error.to_string(),
        },
    }
}

/// GitHub's error, in words that say what to do.
fn explain(body: &Value) -> String {
    let text = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or_default();
    match text("error") {
        "expired_token" => EXPIRED.into(),
        "access_denied" => "The sign-in was cancelled at GitHub.".into(),
        "device_flow_disabled" => "The GitHub app doesn't allow this sign-in: check Enable \
             Device Flow in its settings on GitHub."
            .into(),
        "incorrect_client_credentials" | "unauthorized_client" => {
            "GitHub doesn't know the profile's client ID: check it with proofkin ui github-app \
             on the agent's computer."
                .into()
        }
        "incorrect_device_code" => "GitHub didn't accept the code: sign in again.".into(),
        "" => "GitHub didn't answer the sign-in as expected: try again.".into(),
        error => {
            let said = Some(text("error_description"))
                .filter(|said| !said.is_empty())
                .unwrap_or(error);
            format!("GitHub refused the sign-in: {said}")
        }
    }
}

async fn post_form(
    http: &reqwest::Client,
    url: &str,
    fields: &[(&str, &str)],
) -> Result<(reqwest::StatusCode, Value), String> {
    let form = fields
        .iter()
        .map(|(name, value)| format!("{name}={}", encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let response = http
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(|e| format!("Couldn't reach GitHub: {}", e.without_url()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| format!("Couldn't read GitHub's answer: {}", e.without_url()))?;
    Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_refused_account_makes_new_sign_ins_wait_longer_up_to_fifteen_minutes() {
        let now = Instant::now();
        let mut refusals = Refusals::default();
        assert_eq!(refusals.wait(now), None);
        let waits: Vec<u64> = (0..8).map(|_| refusals.refused(now).as_secs()).collect();
        assert_eq!(waits, [30, 60, 120, 240, 480, 900, 900, 900]);
        assert_eq!(refusals.wait(now), Some(LONGEST_WAIT));
        assert_eq!(refusals.wait(now + LONGEST_WAIT), None);
    }

    #[test]
    fn github_errors_say_what_to_do() {
        for (error, says) in [
            ("expired_token", "expired"),
            ("access_denied", "cancelled"),
            ("device_flow_disabled", "Enable Device Flow"),
            ("incorrect_client_credentials", "client ID"),
            ("", "try again"),
        ] {
            let said = explain(&json!({ "error": error }));
            assert!(said.contains(says), "{error}: {said}");
        }
        let said = explain(&json!({ "error": "odd", "error_description": "Something odd" }));
        assert_eq!(said, "GitHub refused the sign-in: Something odd");
    }
}
