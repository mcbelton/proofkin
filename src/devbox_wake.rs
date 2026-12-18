//! The boss's Dev Box waker (#886). On the boss, the owner turns waking a member's Microsoft Dev
//! Box on or off for each member (`proofkin peers devbox-wake NAME on|off`, [`set_waking`]); it
//! is off by default. Once it is on, the boss can start the Dev Box the member's hello told it is
//! (see [`crate::device`]) and follow the start until the Dev Box runs ([`Waker::wake_member`]),
//! reporting each state: starting, running, or failed with the reason. The boss does so when work
//! waits for the member (see [`crate::agent::DevboxWake`]).
//!
//! The waker runs the pinned Dev Box server, [`DEVBOX_PACKAGE`] [`DEVBOX_VERSION`], with node from
//! its install in Proofkin's own folder, which it installs on first use and checks before each
//! use ([`Install::ensure`]). The server signs in as the owner on the boss's machine (Azure CLI,
//! VS Code, Azure PowerShell or Windows SSO). Without Node.js 18 or later, or without that
//! sign-in, the wake fails, saying why. It calls three tools, and nothing else ([`refusal`]
//! refuses any other call before it reaches the server):
//!
//! - `devbox_resource` with `operation=read` and scope `/projects/*/users/me/devboxes/*`: the dev
//!   boxes of the sign-in, each with its `powerState`, and the `devCenterName` (in its
//!   `additionalProperties`) and `locationInUri` that a start needs;
//! - `devbox_action` with `action=start`, only when the Dev Box isn't running;
//! - `get_operation_status`, with the start's operation (the `name` of the operation status the
//!   start answers with) and the Dev Box's `devCenterName`, `locationInUri` and `projectName`,
//!   which it asks until the start succeeds or fails.
//!
//! The server answers a tool's failure as text that begins `Failed an error:`, not marked an
//! error, and the waker takes it for one.
//!
//! So it never stops, restarts or hibernates a Dev Box. It starts one at most once every 15
//! minutes ([`START_EVERY`]), counted per Dev Box, not per member, as members can share one:
//! the starts are kept in Proofkin's own folder (`mcp/devbox-starts.json`), which every profile
//! and process of the machine goes by.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::device::DevBox;
use crate::mcp::{ArgRule, McpServer};
use crate::mcp_client::{CALL_WAIT, LIST_WAIT, McpClient};
use crate::mcp_preset::devbox::{Install, Npm};
use crate::mcp_preset::{DEVBOX_PACKAGE, DEVBOX_VERSION};
use crate::profile::Profile;

/// How often at most the waker starts one Dev Box.
pub const START_EVERY: Duration = Duration::from_secs(15 * 60);
/// How long it waits between asks of how a start goes.
const POLL: Duration = Duration::from_secs(15);
/// How long it follows a start before it gives up on it.
const FOLLOW_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The scope of its read: every dev box of the signed-in user, in every project.
const READ_SCOPE: &str = "/projects/*/users/me/devboxes/*";
/// The tools it calls, and the only ones it may.
const TOOLS: [&str; 3] = ["devbox_resource", "devbox_action", "get_operation_status"];
/// The file in Proofkin's own folder that keeps when each Dev Box was last started.
const STARTS_FILE: &str = "devbox-starts.json";
/// The most characters told of what the server said.
const MAX_TOLD: usize = 400;
/// The most objects of an answer looked at.
const MAX_OBJECTS: usize = 10_000;
/// The most dev boxes named when the one asked for isn't among them.
const MAX_NAMED: usize = 5;
/// How the Dev Box server begins the text of a tool's failure, which it doesn't mark an error.
const FAILED: &str = "Failed an error:";

/// A state of a wake, as the waker reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeState {
    /// The Dev Box was asked to start, and the waker follows the start.
    Starting,
    /// The Dev Box runs.
    Running,
    /// The waker couldn't make it run: why.
    Failed(String),
}

impl fmt::Display for WakeState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Starting => f.write_str("starting"),
            Self::Running => f.write_str("running"),
            Self::Failed(why) => write!(f, "failed: {why}"),
        }
    }
}

/// Turns waking the Dev Box of `profile`'s member `peer` (its name or endpoint ID) on or off, as
/// `proofkin peers devbox-wake` does: what it did, in a sentence.
pub fn set_waking(profile: &Profile, peer: &str, on: bool) -> Result<String> {
    set_waking_from(
        profile,
        peer,
        on,
        &crate::settings_history::Origin::automatic(),
    )
}

/// [`set_waking`], recording the change in the settings history as made by `origin`.
pub fn set_waking_from(
    profile: &Profile,
    peer: &str,
    on: bool,
    origin: &crate::settings_history::Origin,
) -> Result<String> {
    let ((name, devbox), _) = profile.update_trust_from(origin, |trust| {
        let Some(entry) = trust
            .peers
            .iter()
            .find(|p| p.name == peer || p.id.to_string() == peer)
        else {
            bail!("no allowlisted peer {peer} in profile '{}'", profile.name);
        };
        let (id, name) = (entry.id, entry.name.clone());
        trust.set_devbox_wake(id, on);
        let devbox = trust.devbox_of(&name).cloned();
        Ok((name, devbox))
    })?;
    Ok(match (on, devbox) {
        (false, _) => format!("this agent doesn't start {name}'s Dev Box"),
        (true, Some(devbox)) => format!(
            "this agent may start {name}'s Dev Box, {devbox}, with your Azure sign-in on this \
             machine: at most once every {} minutes, and it never stops it",
            START_EVERY.as_secs() / 60
        ),
        (true, None) => format!(
            "this agent may start {name}'s Dev Box with your Azure sign-in on this machine, once \
             {name} tells it which one it is (its owner names it there with `proofkin agent \
             devbox`)"
        ),
    })
}

/// The boss's waker: the pinned Dev Box server it runs, the npm it installs it with, and the
/// file that keeps when it started each Dev Box.
#[derive(Debug, Clone)]
pub struct Waker {
    install: Install,
    npm: Npm,
    starts: PathBuf,
    /// How long it waits between asks of how a start goes.
    poll: Duration,
    /// How long it follows a start.
    limit: Duration,
}

impl Waker {
    /// The waker of this machine: the server installed in Proofkin's own folder, with npm.
    pub fn new() -> Result<Self> {
        let home = std::path::absolute(crate::profile::data_root()?)
            .context("resolving Proofkin home for the Dev Box waker")?;
        Self::in_home(&home, Npm::system())
    }

    /// The waker of Proofkin home `home`, which installs the server with `npm`.
    pub fn in_home(home: &Path, npm: Npm) -> Result<Self> {
        Ok(Self {
            install: Install::in_home(home, DEVBOX_VERSION)?,
            npm,
            starts: home.join("mcp").join(STARTS_FILE),
            poll: POLL,
            limit: FOLLOW_LIMIT,
        })
    }

    /// The same waker, asking how a start goes every `poll` (tests make it shorter).
    pub fn with_poll(self, poll: Duration) -> Self {
        Self { poll, ..self }
    }

    /// Wakes the Dev Box that `profile`'s member `peer` (its name or endpoint ID) told it is, as
    /// [`Self::wake`] does. Fails, starting nothing, when `peer` isn't allowlisted, when waking
    /// its Dev Box is off, as it is unless the owner turned it on, or when it told no Dev Box. It
    /// reads the saved allowlist, so a change of the setting counts at once.
    pub async fn wake_member(
        &self,
        profile: &Profile,
        peer: &str,
        report: impl FnMut(&WakeState) + Send,
    ) -> Result<WakeState> {
        let trust = profile.trust()?;
        let Some(entry) = trust
            .peers
            .iter()
            .find(|p| p.name == peer || p.id.to_string() == peer)
        else {
            bail!("no allowlisted peer {peer} in profile '{}'", profile.name);
        };
        let name = &entry.name;
        if !trust.wakes_devbox(&entry.id) {
            bail!(
                "waking {name}'s Dev Box is off: `proofkin peers devbox-wake {name} on --profile \
                 {}` turns it on",
                profile.name
            );
        }
        let Some(devbox) = trust.devbox_of(name).cloned() else {
            bail!(
                "{name} hasn't told this agent which Dev Box it is: its owner names it there with \
                 `proofkin agent devbox`"
            );
        };
        Ok(self.wake(&devbox, report).await)
    }

    /// Makes `devbox` run: reads it, and if it isn't running starts it, unless it started it
    /// less than [`START_EVERY`] ago, then follows the start until the Dev Box runs or the start
    /// fails. Reports each state to `report`, and gives the last: starting once it asked the Dev
    /// Box to start, then running, or failed with the reason.
    pub async fn wake(
        &self,
        devbox: &DevBox,
        mut report: impl FnMut(&WakeState) + Send,
    ) -> WakeState {
        let state = self
            .run(devbox, &mut report)
            .await
            .unwrap_or_else(WakeState::Failed);
        report(&state);
        state
    }

    async fn run(
        &self,
        devbox: &DevBox,
        report: &mut (dyn FnMut(&WakeState) + Send),
    ) -> Result<WakeState, String> {
        self.install
            .ensure(&self.npm)
            .await
            .map_err(|e| format!("{e:#}"))?;
        let mut session = Session::start(self.server()?).await?;
        let found = session.find(devbox).await?;
        if found.running() {
            return Ok(WakeState::Running);
        }
        let start = found.start()?;
        let now = crate::runs::unix_now();
        let taken = take_start(&self.starts, devbox, now).map_err(|e| {
            format!("couldn't tell when it was last started, so it isn't started: {e:#}")
        })?;
        if let Some(ago) = taken {
            return Err(held(ago));
        }
        let said = session
            .call("devbox_action", start)
            .await
            .map_err(|why| format!("its start failed: {why}"))?;
        report(&WakeState::Starting);
        let Some(operation) = operation_of(&said) else {
            return Err(format!(
                "it was asked to start, but the Dev Box server's answer names no operation to \
                 follow: {}",
                told(&said)
            ));
        };
        self.follow(&mut session, &found, &operation).await
    }

    /// Asks how the start `operation` of `found` goes, every [`Self::poll`], until it ends or
    /// [`Self::limit`] passes.
    async fn follow(
        &self,
        session: &mut Session,
        found: &Found,
        operation: &str,
    ) -> Result<WakeState, String> {
        let started = Instant::now();
        loop {
            tokio::time::sleep(self.poll).await;
            let said = session
                .call("get_operation_status", found.status(operation))
                .await
                .map_err(|why| format!("couldn't follow its start: {why}"))?;
            match Progress::of(&said) {
                Some(Progress::Done) => return Ok(WakeState::Running),
                Some(Progress::Failed(why)) => return Err(format!("its start failed: {why}")),
                Some(Progress::Going) => {}
                None => {
                    return Err(format!(
                        "couldn't follow its start: the Dev Box server's answer has no status: {}",
                        told(&said)
                    ));
                }
            }
            if started.elapsed() >= self.limit {
                return Err(format!(
                    "it wasn't running {} minutes after it was asked to start",
                    self.limit.as_secs() / 60
                ));
            }
        }
    }

    /// The Dev Box server the waker runs: node on its install's script, offering the tools it
    /// calls, with rules that let through only a read and a start.
    fn server(&self) -> Result<McpServer, String> {
        let script = self.install.script();
        let (Some(node), Some(path)) = (self.install.node().to_str(), script.to_str()) else {
            return Err(format!(
                "Proofkin home is not valid UTF-8: {}",
                script.display()
            ));
        };
        let mut server = McpServer::local(node, vec![path.to_owned()]);
        server.tools = TOOLS.map(str::to_owned).to_vec();
        let allow = |tool: &str, arg: &str, value: &str| ArgRule::Allow {
            tool: tool.to_owned(),
            arg: arg.to_owned(),
            values: vec![value.to_owned()],
        };
        server.arg_rules = vec![
            allow("devbox_resource", "operation", "read"),
            allow("devbox_action", "action", "start"),
            ArgRule::Deny {
                tool: "devbox_action".to_owned(),
                arg: "hibernate".to_owned(),
            },
        ];
        Ok(server)
    }
}

/// Why the waker may not call `tool` with `args` on its server `server` ([`Waker::server`]), if
/// it may not: it calls only that server's tools, and its rules let through only a read and a
/// start. So it never stops, restarts, repairs or hibernates a Dev Box.
fn refusal(server: &McpServer, tool: &str, args: &Value) -> Option<String> {
    if !server.tools.iter().any(|t| t == tool) {
        return Some(format!(
            "the Dev Box waker calls only {}, not {tool}",
            server.tools.join(", ")
        ));
    }
    server.arg_refusal(tool, args)
}

/// A session with the waker's Dev Box server, which makes only the calls [`refusal`] lets
/// through.
struct Session {
    client: McpClient,
    server: McpServer,
}

impl Session {
    async fn start(server: McpServer) -> Result<Self, String> {
        let client = McpClient::connect(&server, None, LIST_WAIT)
            .await
            .map_err(|e| format!("couldn't start the Dev Box server ({DEVBOX_PACKAGE}): {e:#}"))?;
        Ok(Self { client, server })
    }

    /// Calls `tool` with `args`, once [`refusal`] lets it: what it answered, or why it didn't.
    /// The server answers a tool's failure as text, `Failed an error: …`, without marking it an
    /// error: that counts as one too.
    async fn call(&mut self, tool: &str, args: Value) -> Result<String, String> {
        if let Some(why) = refusal(&self.server, tool, &args) {
            return Err(why);
        }
        match self.client.call(tool, args, CALL_WAIT).await {
            Ok(answer) if answer.is_error => Err(told(&answer.text)),
            Ok(answer) => match answer.text.trim_start().strip_prefix(FAILED) {
                Some(why) => Err(told(why)),
                None => Ok(answer.text),
            },
            Err(e) => Err(e.message),
        }
    }

    /// `devbox` as the read finds it among the dev boxes of the sign-in.
    async fn find(&mut self, devbox: &DevBox) -> Result<Found, String> {
        let read = json!({ "operation": "read", "scope": READ_SCOPE });
        let said = self.call("devbox_resource", read).await.map_err(|why| {
            format!("couldn't read your dev boxes with your Azure sign-in on this machine: {why}")
        })?;
        let Some(listed) = json_in(&said) else {
            return Err(format!(
                "the Dev Box server's list of your dev boxes isn't one Proofkin can read: {}",
                told(&said)
            ));
        };
        let boxes: Vec<Found> = objects(&listed).into_iter().filter_map(Found::of).collect();
        if let Some(found) = boxes.iter().find(|found| found.is(devbox)) {
            return Ok(found.clone());
        }
        let have = if boxes.is_empty() {
            "it has none".to_owned()
        } else {
            let named: Vec<String> = boxes
                .iter()
                .take(MAX_NAMED)
                .map(ToString::to_string)
                .collect();
            let more = boxes.len().saturating_sub(MAX_NAMED);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!("it has {}{more}", named.join("; "))
        };
        Err(format!(
            "{devbox} isn't among the dev boxes of your Azure sign-in on this machine: {have}"
        ))
    }
}

/// A dev box as the read gives it: its names, where its dev center is, and its power state.
#[derive(Debug, Clone)]
struct Found {
    name: String,
    project: String,
    dev_center: String,
    location: Option<String>,
    power: Option<String>,
}

impl Found {
    /// The dev box `object` is, if it is one: it has a name, a project and a dev center, the
    /// latter in its `additionalProperties`.
    fn of(object: &Map<String, Value>) -> Option<Self> {
        let more = field(object, "additionalProperties").and_then(Value::as_object);
        let text = |object: &Map<String, Value>, key: &str| {
            field(object, key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let either = |key: &str| text(object, key).or_else(|| more.and_then(|m| text(m, key)));
        Some(Self {
            name: text(object, "name")?,
            project: text(object, "projectName")?,
            dev_center: either("devCenterName")?,
            location: either("locationInUri"),
            power: text(object, "powerState"),
        })
    }

    /// Whether it is `devbox`: Azure doesn't tell names apart by case.
    fn is(&self, devbox: &DevBox) -> bool {
        self.name.eq_ignore_ascii_case(&devbox.name)
            && self.project.eq_ignore_ascii_case(&devbox.project)
            && self.dev_center.eq_ignore_ascii_case(&devbox.dev_center)
    }

    fn running(&self) -> bool {
        self.power
            .as_deref()
            .is_some_and(|power| power.eq_ignore_ascii_case("Running"))
    }

    /// The arguments of `devbox_action` that start it.
    fn start(&self) -> Result<Value, String> {
        let Some(location) = &self.location else {
            return Err(
                "the Dev Box server didn't say where its dev center is (locationInUri), which a \
                 start needs"
                    .to_owned(),
            );
        };
        Ok(json!({
            "action": "start",
            "scope": format!("/projects/{}/users/me/devboxes/{}", self.project, self.name),
            "devCenterName": self.dev_center,
            "locationInUri": location,
        }))
    }

    /// The arguments of `get_operation_status` that ask how its operation `operation` goes: the
    /// server needs its dev center, where it is and its project too.
    fn status(&self, operation: &str) -> Value {
        json!({
            "devCenterName": self.dev_center,
            "locationInUri": self.location,
            "projectName": self.project,
            "operationId": operation,
        })
    }
}

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} in project {} of dev center {}",
            told(&self.name),
            told(&self.project),
            told(&self.dev_center)
        )
    }
}

/// How a start goes, as `get_operation_status` says.
enum Progress {
    Going,
    Done,
    /// It failed or was canceled: why.
    Failed(String),
}

impl Progress {
    /// What answer `said` says, if it says a status: the first one, the shallowest.
    fn of(said: &str) -> Option<Self> {
        let answer = json_in(said)?;
        let objects = objects(&answer);
        let status = objects
            .iter()
            .find_map(|object| field(object, "status")?.as_str())?;
        let status = status.to_ascii_lowercase();
        Some(match status.as_str() {
            "succeeded" => Self::Done,
            "failed" | "canceled" | "cancelled" => {
                let error = objects
                    .iter()
                    .find_map(|object| field(object, "error")?.as_object());
                let said = error.and_then(|error| {
                    field(error, "message")
                        .or_else(|| field(error, "code"))?
                        .as_str()
                });
                Self::Failed(match said {
                    Some(said) => told(said),
                    None => format!("it ended {status}"),
                })
            }
            _ => Self::Going,
        })
    }
}

/// The operation a start's answer `said` names, to follow it: its `operationId`, or, as the
/// server answers with the start's operation status, that status's `name`, else the last part of
/// its `id`, else of the answer's `operationLocation`.
fn operation_of(said: &str) -> Option<String> {
    fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
        field(object, key)?.as_str()
    }
    let answer = json_in(said)?;
    let objects = objects(&answer);
    let anywhere = |key: &str| objects.iter().find_map(|object| text(object, key));
    let last_part = |path: &str| {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        path.trim_end_matches('/')
            .rsplit('/')
            .next()
            .map(str::to_owned)
    };
    let status = objects
        .iter()
        .find(|object| field(object, "status").is_some());
    anywhere("operationId")
        .map(str::to_owned)
        .or_else(|| {
            status
                .and_then(|object| text(object, "name"))
                .map(str::to_owned)
        })
        .or_else(|| status.and_then(|object| last_part(text(object, "id")?)))
        .or_else(|| last_part(anywhere("operationLocation")?))
        .map(|id| id.trim().to_owned())
        .filter(|id| !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control))
}

/// The JSON a tool's answer holds: all of it, or the first JSON value in it, from its first `[`
/// or `{`.
fn json_in(text: &str) -> Option<Value> {
    let text = text.trim();
    if let Ok(value) = serde_json::from_str(text) {
        return Some(value);
    }
    let start = text.find(['[', '{'])?;
    serde_json::Deserializer::from_str(&text[start..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

/// The objects in `value`: it, then those it holds, level by level.
fn objects(value: &Value) -> Vec<&Map<String, Value>> {
    let mut found = Vec::new();
    let mut level = vec![value];
    while !level.is_empty() && found.len() < MAX_OBJECTS {
        let mut next = Vec::new();
        for value in level {
            match value {
                Value::Object(object) => {
                    found.push(object);
                    next.extend(object.values());
                }
                Value::Array(items) => next.extend(items),
                _ => {}
            }
        }
        level = next;
    }
    found
}

/// `object`'s field `key`, whatever the case of its name.
fn field<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    object.get(key).or_else(|| {
        object
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| value)
    })
}

/// What the server said, safe to tell: on one line, at most [`MAX_TOLD`] characters, with
/// anything that looks like a secret hidden.
fn told(text: &str) -> String {
    crate::workiq::notice::clean_to(text.trim(), MAX_TOLD)
}

/// When each Dev Box was last started on this machine, by its [`key`], in Unix seconds.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Starts {
    #[serde(default)]
    starts: BTreeMap<String, u64>,
}

/// `devbox`'s key in [`Starts`]: its dev center, project and name, in lower case, as Azure
/// doesn't tell names apart by case.
fn key(devbox: &DevBox) -> String {
    format!("{}/{}/{}", devbox.dev_center, devbox.project, devbox.name).to_ascii_lowercase()
}

/// Whether `a` and `b` are the same Dev Box, as its starts count it (see [`key`]).
pub(crate) fn same_devbox(a: &DevBox, b: &DevBox) -> bool {
    key(a) == key(b)
}

/// Takes `devbox`'s start at `now` (Unix seconds) in the starts kept at `path`, under its lock,
/// unless it was started less than [`START_EVERY`] before: then, how many seconds before. Fails
/// when the starts kept can't be read, so a Dev Box is never started without them.
fn take_start(path: &Path, devbox: &DevBox, now: u64) -> Result<Option<u64>> {
    let _lock = crate::store::FileLock::acquire(path)?;
    let mut starts: Starts = match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Starts::default(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let every = START_EVERY.as_secs();
    starts
        .starts
        .retain(|_, at| now.saturating_sub(*at) < every);
    let key = key(devbox);
    if let Some(at) = starts.starts.get(&key) {
        return Ok(Some(now.saturating_sub(*at)));
    }
    starts.starts.insert(key, now);
    let mut bytes = serde_json::to_vec_pretty(&starts)?;
    bytes.push(b'\n');
    crate::store::write_atomic(path, &bytes)?;
    Ok(None)
}

/// Why a Dev Box started `ago` seconds ago isn't started again.
fn held(ago: u64) -> String {
    let every = START_EVERY.as_secs();
    let when = match ago / 60 {
        0 => "less than a minute ago".to_owned(),
        1 => "a minute ago".to_owned(),
        minutes => format!("{minutes} minutes ago"),
    };
    let wait = every.saturating_sub(ago).div_ceil(60);
    format!(
        "it was started {when}, and Proofkin starts a Dev Box at most once every {} minutes: not \
         again for {wait} min",
        every / 60
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use iroh::SecretKey;

    use super::*;
    use crate::Access;
    use crate::device::{DevBoxFact, Facts, Source};
    use crate::trust::TrustedPeer;

    /// A fake npm (tests/fixtures/fake_npm.cjs) in a folder of its own, with the fake Dev Box
    /// server it installs (devbox_mcp.mjs, on fake_mcp.mjs) and the dev boxes that server has
    /// (devboxes.json), and a Proofkin home and profiles to wake them from.
    struct Fake(tempfile::TempDir);

    impl Fake {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests")
                .join("fixtures");
            let npm = dir.path().join("npm");
            std::fs::create_dir(&npm).unwrap();
            for file in ["fake_npm.cjs", "devbox_mcp.mjs", "fake_mcp.mjs"] {
                std::fs::copy(fixtures.join(file), npm.join(file)).unwrap();
            }
            Self(dir)
        }

        fn npm_file(&self, name: &str) -> PathBuf {
            self.0.path().join("npm").join(name)
        }

        fn home(&self) -> PathBuf {
            self.0.path().join("home")
        }

        /// The waker of the home here, which installs the server with the fake npm and asks
        /// how a start goes every 10 ms.
        fn waker(&self) -> Waker {
            let script = self.npm_file("fake_npm.cjs");
            let npm = Npm::with_program("node", vec![script.into()]);
            let mut waker = Waker::in_home(&self.home(), npm).unwrap();
            waker.poll = Duration::from_millis(10);
            waker
        }

        /// The boss's profile.
        fn boss(&self) -> Profile {
            Profile::open_in(&self.0.path().join("profiles"), "boss").unwrap()
        }

        /// Gives the fake server `state`: its dev boxes, and whether it is signed in.
        fn holds(&self, state: Value) {
            std::fs::write(self.npm_file("devboxes.json"), state.to_string()).unwrap();
        }

        fn state(&self) -> Value {
            let text = std::fs::read_to_string(self.npm_file("devboxes.json")).unwrap();
            serde_json::from_str(&text).unwrap()
        }

        /// The fake server's dev box `name`, as it is now.
        fn devbox(&self, name: &str) -> Value {
            let state = self.state();
            let boxes = state["devBoxes"].as_array().unwrap();
            boxes.iter().find(|b| b["name"] == name).unwrap().clone()
        }

        /// Turns the fake server's dev box `name` to `power`, as its owner would.
        fn power(&self, name: &str, power: &str) {
            let mut state = self.state();
            let boxes = state["devBoxes"].as_array_mut().unwrap();
            let found = boxes.iter_mut().find(|b| b["name"] == name).unwrap();
            found["powerState"] = power.into();
            self.holds(state);
        }

        /// The tools the fake server was called with, in order.
        fn calls(&self) -> Vec<(String, Value)> {
            self.logged()
                .into_iter()
                .filter_map(|entry| entry.get("call").cloned())
                .map(|call| {
                    (
                        call["name"].as_str().unwrap().to_owned(),
                        call["arguments"].clone(),
                    )
                })
                .collect()
        }

        /// How many times the fake server started, for a check or a wake.
        fn server_starts(&self) -> usize {
            let logged = self.logged();
            logged
                .iter()
                .filter(|entry| entry.get("start").is_some())
                .count()
        }

        fn logged(&self) -> Vec<Value> {
            std::fs::read_to_string(self.npm_file("starts.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        /// How many times npm ran.
        fn npm_runs(&self) -> usize {
            std::fs::read_to_string(self.npm_file("calls.jsonl"))
                .unwrap_or_default()
                .lines()
                .count()
        }

        /// How many times the fake server was asked to start its dev box `name`.
        fn starts_of(&self, name: &str) -> usize {
            let scope = format!("/projects/proofkin/users/me/devboxes/{name}");
            self.calls()
                .iter()
                .filter(|(tool, args)| tool == "devbox_action" && args["scope"] == scope)
                .count()
        }

        /// The starts kept in the home here, as saved.
        fn kept_starts(&self) -> PathBuf {
            self.home().join("mcp").join(STARTS_FILE)
        }
    }

    /// A dev box of the fake server: `name` in project proofkin of dev center contoso-dc, in
    /// `power` state.
    fn dev_box(name: &str, power: &str) -> Value {
        json!({
            "devCenterName": "contoso-dc",
            "locationInUri": "westus3",
            "projectName": "proofkin",
            "name": name,
            "powerState": power,
        })
    }

    /// The Dev Box `name` in project proofkin of dev center contoso-dc, as a member tells it.
    fn devbox(name: &str) -> DevBox {
        DevBox::new("contoso-dc", "proofkin", name).unwrap()
    }

    /// Allowlists `name` on `boss`, as a member whose hello told it is `devbox`: its key.
    fn member(boss: &Profile, name: &str, devbox: Option<&DevBox>) -> SecretKey {
        let key = SecretKey::generate();
        let id = key.public();
        let facts = Facts {
            device: None,
            devbox: devbox.map(|devbox| DevBoxFact {
                devbox: devbox.clone(),
                source: Source::Set,
            }),
        };
        boss.update_trust(|trust| {
            trust.allow(TrustedPeer {
                name: name.into(),
                id,
                addrs: BTreeSet::new(),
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
            });
            trust.remember_device(&id, facts);
            Ok(())
        })
        .unwrap();
        key
    }

    /// Wakes `devbox` with `waker`: the states it reported, in order.
    async fn woke(waker: &Waker, devbox: &DevBox) -> Vec<WakeState> {
        let mut states = Vec::new();
        let last = waker.wake(devbox, |state| states.push(state.clone())).await;
        assert_eq!(states.last(), Some(&last), "the last state is reported");
        states
    }

    /// Wakes the Dev Box of `boss`'s member `name` with `waker`: the states it reported.
    async fn woke_member(waker: &Waker, boss: &Profile, name: &str) -> Vec<WakeState> {
        let mut states = Vec::new();
        let last = waker
            .wake_member(boss, name, |state| states.push(state.clone()))
            .await
            .unwrap();
        assert_eq!(states.last(), Some(&last), "the last state is reported");
        states
    }

    fn failed(why: &str) -> WakeState {
        WakeState::Failed(why.to_owned())
    }

    /// The waker follows a start by the operation its answer names (#886): the operation status
    /// @microsoft/devbox-mcp 0.0.3-alpha.4 answers a start with names it by its `name`, else the
    /// last part of its `id`, else of an `operationLocation`; an `operationId` comes first. An
    /// answer that names none, as a failure's text, gives none.
    #[test]
    fn devbox_start_answer_names_operation_to_follow() {
        let uuid = "6f1c4a8e-2b3d-4e5f-9a0b-1c2d3e4f5a6b";
        let status = json!({
            "id": format!("/projects/proofkin/operationstatuses/{uuid}"),
            "name": uuid,
            "status": "Running",
            "resourceId": "/projects/proofkin/users/me/devboxes/beltoalb",
            "properties": {},
            "error": null,
        });
        let followed = |answer: &Value| operation_of(&answer.to_string());
        assert_eq!(followed(&status).as_deref(), Some(uuid));
        let mut by_id = status.clone();
        by_id.as_object_mut().unwrap().remove("name");
        assert_eq!(followed(&by_id).as_deref(), Some(uuid));
        let location = json!({
            "operationLocation": format!(
                "https://contoso-dc.westus3.devcenter.azure.com/projects/proofkin/operationstatuses/{uuid}?api-version=2024-02-01"
            ),
        });
        assert_eq!(followed(&location).as_deref(), Some(uuid));
        let mut with_id = status;
        with_id["operationId"] = "op-1".into();
        assert_eq!(followed(&with_id).as_deref(), Some("op-1"));
        assert_eq!(operation_of("Failed an error: Forbidden"), None);
        assert_eq!(followed(&json!({ "status": "Running" })), None);
    }

    /// The owner turns waking a member's Dev Box on or off on the boss, per member (#886). It
    /// is off by default, and while it is off the waker starts nothing for the member: it
    /// refuses before it installs or starts the Dev Box server, also for a member that shares a
    /// Dev Box with one whose waking is on. The choice is kept when the member is allowed again,
    /// moves with a rotated key and goes with the member's entry.
    #[tokio::test]
    async fn devbox_wake_off_by_default() {
        let fake = Fake::new();
        fake.holds(json!({ "devBoxes": [dev_box("beltoalb", "Deallocated")] }));
        let (boss, waker) = (fake.boss(), fake.waker());
        let beltoalb = devbox("beltoalb");
        let first = member(&boss, "belton-devbox", Some(&beltoalb));
        let second = member(&boss, "belton-devbox2", Some(&beltoalb));
        let trust = boss.trust().unwrap();
        assert!(!trust.wakes_devbox(&first.public()));
        assert!(!trust.wakes_devbox(&second.public()));
        let saved = std::fs::read_to_string(boss.trust_path()).unwrap();
        assert!(!saved.contains("devbox_wake"), "{saved}");

        // Off, the waker refuses: nothing is installed, the server never starts.
        let mut reported = Vec::new();
        let err = waker
            .wake_member(&boss, "belton-devbox", |state| reported.push(state.clone()))
            .await
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "waking belton-devbox's Dev Box is off: `proofkin peers devbox-wake belton-devbox on \
             --profile boss` turns it on"
        );
        assert!(reported.is_empty());
        assert_eq!((fake.npm_runs(), fake.server_starts()), (0, 0));

        // On for one member, as `proofkin peers devbox-wake belton-devbox on` turns it on, its
        // Dev Box is woken; the other member's stays off, though it is the same Dev Box.
        let said = set_waking(&boss, &first.public().to_string(), true).unwrap();
        assert_eq!(
            said,
            "this agent may start belton-devbox's Dev Box, beltoalb in project proofkin of dev \
             center contoso-dc, with your Azure sign-in on this machine: at most once every 15 \
             minutes, and it never stops it"
        );
        let trust = boss.trust().unwrap();
        assert!(trust.wakes_devbox(&first.public()));
        assert!(!trust.wakes_devbox(&second.public()));
        assert_eq!(
            woke_member(&waker, &boss, "belton-devbox").await,
            [WakeState::Starting, WakeState::Running]
        );
        assert_eq!(fake.npm_runs(), 1, "installed on first use");
        let calls = fake.calls().len();
        let err = waker
            .wake_member(&boss, "belton-devbox2", |_| {})
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("waking belton-devbox2's Dev Box is off")
        );

        // Off again, the waker refuses again, and calls nothing. The settings history says the
        // owner turned it off with the CLI (#2622).
        let said = set_waking_from(
            &boss,
            "belton-devbox",
            false,
            &crate::settings_history::Origin::cli(),
        )
        .unwrap();
        assert_eq!(said, "this agent doesn't start belton-devbox's Dev Box");
        let history = crate::settings_history::History::load(
            &crate::settings_history::History::path(&boss.dir),
        )
        .unwrap();
        let setting = format!("{}{}", crate::trust::PEER_SETTING, first.public());
        let last = history.changes(&setting).last().unwrap();
        assert_eq!(
            (&last.by, last.via, &last.after["devbox_wake"]),
            (
                &crate::settings_history::By::Owner,
                crate::settings_history::Via::Cli,
                &serde_json::json!(false)
            )
        );
        let err = waker
            .wake_member(&boss, "belton-devbox", |_| {})
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("waking belton-devbox's Dev Box is off")
        );
        assert_eq!(fake.calls().len(), calls);

        // A member that told no Dev Box can have it on, but nothing is woken until it tells one.
        member(&boss, "laptop", None);
        let said = set_waking(&boss, "laptop", true).unwrap();
        assert!(said.ends_with("once laptop tells it which one it is (its owner names it there with `proofkin agent devbox`)"), "{said}");
        let err = waker
            .wake_member(&boss, "laptop", |_| {})
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("laptop hasn't told this agent which Dev Box it is")
        );
        assert_eq!(fake.calls().len(), calls);
        let err = set_waking(&boss, "nobody", true).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no allowlisted peer nobody in profile 'boss'"
        );

        // The choice is kept when the member is allowed again, moves with a rotated key, and
        // goes with the member's entry.
        set_waking(&boss, "belton-devbox", true).unwrap();
        let mut trust = boss.trust().unwrap();
        let entry = trust.get(&first.public()).unwrap().clone();
        trust.allow(entry);
        assert!(trust.wakes_devbox(&first.public()));
        let new = SecretKey::generate();
        let now = crate::runs::unix_now();
        let statement =
            crate::keys::KeySuccessor::sign(&first, new.public(), now, crate::keys::DEFAULT_GRACE)
                .unwrap();
        trust
            .apply_successors(std::slice::from_ref(&statement), now)
            .unwrap();
        assert!(trust.wakes_devbox(&new.public()));
        assert!(
            trust.wakes_devbox(&first.public()),
            "the old key goes as the new one"
        );
        assert!(trust.devbox_wake.contains(&new.public()));
        assert!(!trust.devbox_wake.contains(&first.public()));
        trust.remove("belton-devbox");
        assert!(!trust.devbox_wake.contains(&new.public()));
    }

    /// The waker installs the pinned Dev Box server on first use, reads the Dev Box with
    /// devbox_resource, starts it with devbox_action when it isn't running, and asks
    /// get_operation_status until it runs, reporting starting, then running (#886). A Dev Box
    /// that runs already is only read. A start that fails, a Dev Box the sign-in doesn't have,
    /// no Azure sign-in and no Node.js 18 or later each fail, saying why.
    #[tokio::test]
    async fn devbox_waker_starts_and_follows_until_running() {
        let fake = Fake::new();
        let mut failing = dev_box("failing-box", "Deallocated");
        failing["failStart"] = "There isn't enough capacity in the pool".into();
        fake.holds(json!({ "devBoxes": [
            dev_box("beltoalb", "Deallocated"),
            dev_box("running-box", "Running"),
            failing,
        ] }));
        let waker = fake.waker();
        let read = (
            "devbox_resource".to_owned(),
            json!({ "operation": "read", "scope": "/projects/*/users/me/devboxes/*" }),
        );

        // Not running, it is installed on first use, read, started, and followed until it runs.
        assert!(!fake.home().join("mcp").join("devbox").exists());
        assert_eq!(
            woke(&waker, &devbox("beltoalb")).await,
            [WakeState::Starting, WakeState::Running]
        );
        assert_eq!(fake.npm_runs(), 1);
        let calls = fake.calls();
        assert_eq!(calls[0], read);
        let start = json!({
            "action": "start",
            "scope": "/projects/proofkin/users/me/devboxes/beltoalb",
            "devCenterName": "contoso-dc",
            "locationInUri": "westus3",
        });
        assert_eq!(calls[1], ("devbox_action".to_owned(), start));
        let operations = fake.state()["operations"].as_object().unwrap().clone();
        let operation = operations.keys().next().unwrap();
        let status = (
            "get_operation_status".to_owned(),
            json!({
                "devCenterName": "contoso-dc",
                "locationInUri": "westus3",
                "projectName": "proofkin",
                "operationId": operation,
            }),
        );
        // The fake's start runs for two answers, then succeeds.
        assert_eq!(calls[2..], [status.clone(), status.clone(), status]);
        assert_eq!(fake.devbox("beltoalb")["powerState"], "Running");

        // Running already, it is only read, and not installed again.
        assert_eq!(
            woke(&waker, &devbox("running-box")).await,
            [WakeState::Running]
        );
        assert_eq!(&fake.calls()[calls.len()..], std::slice::from_ref(&read));
        assert_eq!(fake.npm_runs(), 1);

        // A start that fails: starting, then failed with what the Dev Box service said.
        assert_eq!(
            woke(&waker, &devbox("failing-box")).await,
            [
                WakeState::Starting,
                failed("its start failed: There isn't enough capacity in the pool"),
            ]
        );
        assert_eq!(fake.devbox("failing-box")["powerState"], "Deallocated");

        // A Dev Box the sign-in doesn't have: failed, naming those it has, and nothing started.
        let calls = fake.calls().len();
        assert_eq!(
            woke(&waker, &devbox("elsewhere")).await,
            [failed(
                "elsewhere in project proofkin of dev center contoso-dc isn't among the dev boxes \
                 of your Azure sign-in on this machine: it has beltoalb in project proofkin of \
                 dev center contoso-dc; running-box in project proofkin of dev center \
                 contoso-dc; failing-box in project proofkin of dev center contoso-dc"
            )]
        );
        assert_eq!(&fake.calls()[calls..], std::slice::from_ref(&read));

        // Without an Azure sign-in, the read fails, saying why, and nothing is started.
        let mut state = fake.state();
        state["signedIn"] = false.into();
        fake.holds(state);
        fake.power("beltoalb", "Deallocated");
        assert_eq!(
            woke(&waker, &devbox("beltoalb")).await,
            [failed(
                "couldn't read your dev boxes with your Azure sign-in on this machine: No Azure \
                 account is signed in on this machine: sign in with Azure CLI (az login), VS \
                 Code, Azure PowerShell or Windows"
            )]
        );
        assert_eq!(fake.calls()[calls + 1..], [read]);

        // Without Node.js 18 or later, it fails before anything runs, saying what to install.
        let (calls, starts) = (fake.calls().len(), fake.server_starts());
        let no_node = Waker {
            install: waker
                .install
                .clone()
                .with_node(fake.0.path().join("no-such-node")),
            ..waker.clone()
        };
        assert_eq!(
            woke(&no_node, &devbox("beltoalb")).await,
            [failed(
                "@microsoft/devbox-mcp 0.0.3-alpha.4 can't run here: node not found: install \
                 Node.js 18 or later"
            )]
        );
        assert_eq!((fake.calls().len(), fake.server_starts()), (calls, starts));
    }

    /// The waker starts a Dev Box at most once every 15 minutes, counted per Dev Box, not per
    /// member (#886): once a member's wake started it, a wake for that member or another that
    /// shares the Dev Box (as belton-devbox and belton-devbox2 share beltoalb) doesn't start it
    /// again and says when it may, whatever case the member names it in; another Dev Box isn't
    /// held by it, and 15 minutes after the start, it is started again.
    #[tokio::test]
    async fn devbox_started_at_most_once_per_15_minutes() {
        let fake = Fake::new();
        fake.holds(json!({ "devBoxes": [
            dev_box("beltoalb", "Deallocated"),
            dev_box("other-box", "Deallocated"),
        ] }));
        let (boss, waker) = (fake.boss(), fake.waker());
        let shouted = DevBox::new("Contoso-DC", "Proofkin", "BELTOALB").unwrap();
        for (name, devbox) in [
            ("belton-devbox", devbox("beltoalb")),
            ("belton-devbox2", shouted),
            ("other", devbox("other-box")),
        ] {
            member(&boss, name, Some(&devbox));
            set_waking(&boss, name, true).unwrap();
        }

        assert_eq!(
            woke_member(&waker, &boss, "belton-devbox").await,
            [WakeState::Starting, WakeState::Running]
        );
        assert_eq!(fake.starts_of("beltoalb"), 1);
        // Its owner stops it again: within 15 minutes, no member's wake starts it again.
        fake.power("beltoalb", "Deallocated");
        let held = failed(
            "it was started less than a minute ago, and Proofkin starts a Dev Box at most once \
             every 15 minutes: not again for 15 min",
        );
        for name in ["belton-devbox2", "belton-devbox"] {
            assert_eq!(
                woke_member(&waker, &boss, name).await,
                std::slice::from_ref(&held)
            );
        }
        assert_eq!(fake.starts_of("beltoalb"), 1);
        assert_eq!(fake.devbox("beltoalb")["powerState"], "Deallocated");

        // Another Dev Box isn't held by it.
        assert_eq!(
            woke_member(&waker, &boss, "other").await,
            [WakeState::Starting, WakeState::Running]
        );

        // The starts are kept in Proofkin's own folder, by Dev Box: 14 minutes after the start
        // it is still held, and 15 minutes after, it is started again.
        let kept = fake.kept_starts();
        let mut starts: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
        let ids: Vec<&String> = starts["starts"].as_object().unwrap().keys().collect();
        assert_eq!(
            ids,
            [
                "contoso-dc/proofkin/beltoalb",
                "contoso-dc/proofkin/other-box"
            ]
        );
        let at = starts["starts"]["contoso-dc/proofkin/beltoalb"]
            .as_u64()
            .unwrap();
        starts["starts"]["contoso-dc/proofkin/beltoalb"] = (at - 14 * 60).into();
        std::fs::write(&kept, starts.to_string()).unwrap();
        assert_eq!(
            woke_member(&waker, &boss, "belton-devbox2").await,
            [failed(
                "it was started 14 minutes ago, and Proofkin starts a Dev Box at most once every \
                 15 minutes: not again for 1 min"
            )]
        );
        starts["starts"]["contoso-dc/proofkin/beltoalb"] = (at - 15 * 60).into();
        std::fs::write(&kept, starts.to_string()).unwrap();
        assert_eq!(
            woke_member(&waker, &boss, "belton-devbox2").await,
            [WakeState::Starting, WakeState::Running]
        );
        assert_eq!(fake.starts_of("beltoalb"), 2);
        assert_eq!(fake.starts_of("other-box"), 1);
    }

    /// The waker calls only devbox_resource read, devbox_action start and get_operation_status
    /// (#886): whatever state a Dev Box is in, running, deallocated, hibernated or powered off,
    /// and when its start fails, it never stops, restarts or hibernates it, and starts it only
    /// when it isn't running. Any other call is refused before it reaches the server.
    #[tokio::test]
    async fn devbox_waker_never_stops_or_hibernates() {
        let fake = Fake::new();
        let mut failing = dev_box("failing-box", "Deallocated");
        failing["failStart"] = "The dev box couldn't start".into();
        fake.holds(json!({ "devBoxes": [
            dev_box("running-box", "Running"),
            dev_box("stopped-box", "Deallocated"),
            dev_box("hibernated-box", "Hibernated"),
            dev_box("off-box", "PoweredOff"),
            failing,
        ] }));
        let waker = fake.waker();
        let names = [
            "running-box",
            "stopped-box",
            "hibernated-box",
            "off-box",
            "failing-box",
        ];
        for name in names {
            woke(&waker, &devbox(name)).await;
        }
        let calls = fake.calls();
        for (tool, args) in &calls {
            match tool.as_str() {
                "devbox_resource" => assert_eq!(
                    args,
                    &json!({ "operation": "read", "scope": "/projects/*/users/me/devboxes/*" })
                ),
                "devbox_action" => {
                    assert_eq!(args["action"], "start", "{args}");
                    assert!(args.get("hibernate").is_none(), "{args}");
                }
                "get_operation_status" => {}
                other => panic!("it called {other} with {args}"),
            }
        }
        let started: Vec<usize> = names.iter().map(|name| fake.starts_of(name)).collect();
        assert_eq!(started, [0, 1, 1, 1, 1]);
        for (name, power) in [
            ("running-box", "Running"),
            ("stopped-box", "Running"),
            ("hibernated-box", "Running"),
            ("off-box", "Running"),
            ("failing-box", "Deallocated"),
        ] {
            assert_eq!(fake.devbox(name)["powerState"], power, "{name}");
        }

        // A call to stop, restart, repair or hibernate a Dev Box, or of another tool, is refused
        // before it reaches the server.
        let server = waker.server().unwrap();
        let box_scope = "/projects/proofkin/users/me/devboxes/running-box";
        for (tool, args) in [
            (
                "devbox_resource",
                json!({ "operation": "read", "scope": READ_SCOPE }),
            ),
            (
                "devbox_action",
                json!({ "action": "start", "scope": box_scope }),
            ),
            ("get_operation_status", json!({ "operationId": "op-1" })),
        ] {
            assert_eq!(refusal(&server, tool, &args), None, "{tool} {args}");
        }
        for (tool, args) in [
            (
                "devbox_action",
                json!({ "action": "stop", "scope": box_scope }),
            ),
            (
                "devbox_action",
                json!({ "action": "stop", "hibernate": true }),
            ),
            (
                "devbox_action",
                json!({ "action": "start", "hibernate": true }),
            ),
            ("devbox_action", json!({ "action": "hibernate" })),
            ("devbox_action", json!({ "action": "restart" })),
            ("devbox_action", json!({ "action": "repair" })),
            ("devbox_action", json!({ "action": "getRemoteConnection" })),
            (
                "devbox_action",
                json!({ "action": "start", "ACTION": "stop" }),
            ),
            ("devbox_action", json!({ "action": ["start", "stop"] })),
            ("devbox_action", json!({ "scope": box_scope })),
            ("devbox_action", json!("stop")),
            (
                "devbox_resource",
                json!({ "operation": "delete", "scope": box_scope }),
            ),
            (
                "devbox_resource",
                json!({ "operation": "create", "scope": box_scope }),
            ),
            ("schedule_resource", json!({ "action": "delayAll" })),
            ("task_resource", json!({ "operation": "runTasks" })),
            ("devbox_entra_id_check", json!({})),
            ("devbox.action", json!({ "action": "stop" })),
        ] {
            assert!(refusal(&server, tool, &args).is_some(), "{tool} {args}");
        }
        assert_eq!(
            refusal(&server, "devbox_action", &json!({ "action": "stop" })).unwrap(),
            "refused by the rule --allow-arg devbox_action:action=start: action is \"stop\""
        );
        assert_eq!(
            refusal(
                &server,
                "schedule_resource",
                &json!({ "action": "skipAll" })
            )
            .unwrap(),
            "the Dev Box waker calls only devbox_resource, devbox_action, \
             get_operation_status, not schedule_resource"
        );
        let mut session = Session::start(server).await.unwrap();
        for args in [
            json!({ "action": "stop", "scope": box_scope, "devCenterName": "contoso-dc",
                    "locationInUri": "westus3", "hibernate": true }),
            json!({ "action": "restart", "scope": box_scope, "devCenterName": "contoso-dc",
                    "locationInUri": "westus3" }),
        ] {
            let why = session.call("devbox_action", args).await.unwrap_err();
            assert!(why.starts_with("refused by the rule"), "{why}");
        }
        assert_eq!(fake.calls(), calls, "nothing reached the server");
        assert_eq!(fake.devbox("running-box")["powerState"], "Running");
    }
}
