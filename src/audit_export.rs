//! Sends this agent's audit records to a sink as they're written (#1214): a file (such as on
//! a file share), a syslog server or an HTTPS endpoint such as a log ingestion API. The owner
//! names the sink (`proofkin audit --export`), else the enterprise default
//! `PROOFKIN_AUDIT_SINK` does. Each event carries the record as the audit log has it, the
//! agent's proven account and the requester's (#1204).
//!
//! The audit log is the outbox: `audit-export.json` keeps how much of it the sink has, so
//! while the sink fails the records wait in the log, and go in order once it works. A record
//! may arrive twice (say, a file share that failed partway through a write): its `seq` with
//! the agent's key names it, so the sink can drop the copy.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::EndpointId;
use reqwest::Url;
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::audit::search::By;
use crate::audit::{AuditRecord, MergeHoldEvent};
use crate::profile::Profile;
use crate::store::FileLock;
use crate::trust::{ProvenGithub, TrustStore};

/// The enterprise default sink, `PROOFKIN_AUDIT_SINK`, for agents whose owner names none.
const SINK_SETTING: &str = "AUDIT_SINK";
/// The header the enterprise default HTTPS sink needs, `PROOFKIN_AUDIT_SINK_HEADER`
/// (`NAME=VALUE`).
const HEADER_SETTING: &str = "AUDIT_SINK_HEADER";
const SYSLOG_PORT: u16 = 514;
/// RFC 5424 priority: facility 13 (log audit), severity 6 (informational).
const SYSLOG_PRI: u8 = 13 * 8 + 6;
/// The most of the log one send takes, so a sink that was down for long gets it in parts.
const BATCH_BYTES: u64 = 1 << 20;
/// How often the agent looks for records other processes wrote (the CLI, for one).
const POLL: Duration = Duration::from_secs(2);
/// The first wait before trying a failing sink again; it doubles up to [`MAX_RETRY`].
const RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(300);
const TIMEOUT: Duration = Duration::from_secs(10);
const FORMS: &str =
    "give an https:// URL, syslog://host[:port] or the absolute path of a file or folder";

/// Where audit events go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sink {
    /// JSON lines appended to a file. A folder (one that exists, or a path ending in a
    /// separator) gets a file per agent, named by its key.
    File(PathBuf),
    /// RFC 5424 messages over TCP (RFC 6587 octet counting), in the log audit facility.
    Syslog { host: String, port: u16 },
    /// A JSON array of events in a POST to an HTTPS URL (HTTP only on this machine).
    Https(Url),
}

impl Sink {
    /// Reads a sink as an owner or the enterprise default names it: `https://…`,
    /// `syslog://host[:port]`, or the absolute path of a file or folder.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        ensure!(!text.is_empty(), "the audit sink is empty: {FORMS}");
        let scheme = text
            .split_once("://")
            .map(|(scheme, _)| scheme.to_ascii_lowercase());
        match scheme.as_deref() {
            Some("syslog") => {
                let form = "give a syslog server as syslog://host[:port]";
                let url = Url::parse(text).map_err(|_| anyhow!(form))?;
                ensure!(
                    url.username().is_empty()
                        && url.password().is_none()
                        && matches!(url.path(), "" | "/")
                        && url.query().is_none()
                        && url.fragment().is_none(),
                    form
                );
                let host = url
                    .host_str()
                    .filter(|host| !host.is_empty())
                    .context(form)?;
                Ok(Self::Syslog {
                    host: host
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .to_owned(),
                    port: url.port().unwrap_or(SYSLOG_PORT),
                })
            }
            Some("https" | "http") => {
                let url =
                    Url::parse(text).map_err(|_| anyhow!("the audit sink isn't a URL: {FORMS}"))?;
                ensure!(
                    url.host_str().is_some_and(|host| !host.is_empty()),
                    "the audit sink's URL has no host: {FORMS}"
                );
                ensure!(
                    url.username().is_empty() && url.password().is_none(),
                    "the audit sink's URL can't hold a user name or password: give the header \
                     it needs with --header"
                );
                ensure!(
                    url.scheme() == "https" || is_loopback(&url),
                    "an HTTP audit sink must be on this machine (127.0.0.1, [::1] or \
                     localhost); use HTTPS otherwise"
                );
                Ok(Self::Https(url))
            }
            Some(_) => bail!("the audit sink's scheme isn't one Proofkin sends to: {FORMS}"),
            None => {
                let path = PathBuf::from(text);
                ensure!(
                    path.is_absolute(),
                    "give the audit sink's file or folder as an absolute path"
                );
                Ok(Self::File(path))
            }
        }
    }

    /// The sink in words: an HTTPS URL without its query, which may hold a key.
    pub fn shown(&self) -> String {
        match self {
            Self::File(path) => path.display().to_string(),
            Self::Syslog { host, port } if host.contains(':') => {
                format!("syslog://[{host}]:{port}")
            }
            Self::Syslog { host, port } => format!("syslog://{host}:{port}"),
            Self::Https(url) => {
                let mut shown = url.clone();
                shown.set_query(None);
                shown.set_fragment(None);
                match url.query() {
                    Some(_) => format!("{shown}?…"),
                    None => shown.to_string(),
                }
            }
        }
    }
}

fn is_loopback(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}

/// Who an audit event is about: the agent that wrote it, or who asked for what it records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The agent's profile, its owner's, or the requester's name in the agent's allowlist.
    pub name: String,
    /// Its key (endpoint ID), which every connection to it proves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Its proven GitHub account (#1204): the one the agent's profile signed in with, or the
    /// one the requester proved it signs in with. Not the account an allowlist entry names,
    /// which nobody proved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<ProvenGithub>,
    /// The requester is the agent's owner, on its own machine: a pause, a merge hold, limits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner: bool,
}

/// What a sink gets for each audit record.
#[derive(Serialize)]
struct Event<'a> {
    /// Where the record starts in the agent's audit log: with the agent's key, it names the
    /// record, so a sink can drop one it got twice.
    seq: u64,
    agent: &'a Account,
    /// Who asked for what it records. None for the stand-in's decisions, whose asker stays
    /// in the stand-in's own log.
    requester: Option<Account>,
    /// The record as the audit log has it.
    record: Value,
}

/// Who asked for what a record records, as the record says it.
enum Asker<'a> {
    /// The agent's owner, on this machine.
    Owner,
    /// A peer, by its name and the key its connection proved, when the record has it.
    Peer(&'a str, Option<EndpointId>),
    Nobody,
}

/// Who paused or resumed a plan or a step (#4359): the owner, or their lead session. Another
/// GitHub login or a link token isn't an allowlist identity.
fn pauser(record: &AuditRecord) -> Asker<'_> {
    match record.by() {
        By::You | By::Lead => Asker::Owner,
        _ => Asker::Nobody,
    }
}

fn asker(record: &AuditRecord) -> Asker<'_> {
    match record {
        AuditRecord::Task(task) => Asker::Peer(&task.peer, task.peer_id.parse().ok()),
        AuditRecord::Control(control) => match control.requester {
            Some(id) => Asker::Peer(&control.requested_by, Some(id)),
            None => Asker::Owner,
        },
        AuditRecord::Limits(limits) => match limits.requester {
            Some(id) => Asker::Peer(&limits.limits_by, Some(id)),
            None => Asker::Owner,
        },
        AuditRecord::PeerReview(review) => Asker::Peer(&review.requester, None),
        AuditRecord::PeerApproval(approval) => Asker::Peer(&approval.requester, None),
        // The peer whose GitHub account this agent checked (#1204): its proof, or its pause.
        AuditRecord::PeerAccount(account) => Asker::Peer(&account.peer, Some(account.peer_id)),
        // A step's pause, carried over by a resume of its run, is as its caller's own (#2454).
        AuditRecord::MergeHold(r) if r.merge_hold == MergeHoldEvent::StepHold => pauser(record),
        AuditRecord::Pause(_) | AuditRecord::MergeHold(_) => Asker::Owner,
        AuditRecord::PlanPause(_) => pauser(record),
        // The owner's own plan shared it, with the peer the record names.
        AuditRecord::KnowledgeShare(_) => Asker::Owner,
        // The owner's own conversation: they archived or deleted it, or their settings did.
        AuditRecord::Conversation(_) => Asker::Owner,
        // A change the owner signed off and made from Chat with their own account.
        AuditRecord::ChatAction(_) => Asker::Owner,
        // The owner changed their own plan's priority (#1839).
        AuditRecord::PlanPriority(_) => Asker::Owner,
        AuditRecord::PlanWait(r) if r.by == "you" => Asker::Owner,
        // A GitHub login or a link token isn't an allowlist identity.
        AuditRecord::PlanWait(_) => Asker::Nobody,
        // An action the owner signed off and made from Chat through their other tools.
        AuditRecord::ChatToolAction(_) => Asker::Owner,
        // The owner changed the name their web UI shows a peer by (#1890).
        AuditRecord::PeerName(_) => Asker::Owner,
        // The boss acted for the owner, whose Fix main first setting is on (#1879).
        AuditRecord::FixMain(_) => Asker::Owner,
        // The owner approved a .proofkin/ change of their own plan, or the boss dropped it (#3040).
        AuditRecord::OwnerMerge(_) => Asker::Owner,
        // The owner's Inbox looked at GitHub or Azure DevOps with their accounts (#2192).
        AuditRecord::InboxCall(_) => Asker::Owner,
        // The owner forgot, restored or kept an item of their chat's working memory (#2067).
        AuditRecord::ChatMemory(_) => Asker::Owner,
        // One of the owner's Inbox handlers ran on a request in their Inbox (#2188).
        AuditRecord::InboxRun(_) => Asker::Owner,
        // One of the owner's Inbox handlers made a change, signed off or on its own (#2188).
        AuditRecord::InboxAct(_) => Asker::Owner,
        // The owner deleted requests, marked them done or undid either.
        AuditRecord::InboxDelete(_) | AuditRecord::InboxDone(_) => Asker::Owner,
        // This agent's housekeeping deleted a task branch by its owner's limits (#4182).
        AuditRecord::BranchRemoved(_) => Asker::Owner,
        AuditRecord::WorkerEdit(_) => Asker::Owner,
        AuditRecord::StandIn(_) => Asker::Nobody,
    }
}

/// How far each sink got, in `audit-export.json` in the profile.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    sinks: BTreeMap<String, Progress>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Progress {
    /// The bytes of the audit log the sink has.
    sent: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<Last>,
}

/// The last send: when, and why it failed.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Last {
    at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Who chose where an agent's audit records go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chosen {
    Owner,
    Enterprise,
}

/// The sink `profile`'s audit records go to, as set, and who set it: its owner, else the
/// enterprise default.
fn chosen(profile: &Profile) -> Option<(String, Chosen)> {
    match &profile.config.audit_sink {
        Some(sink) => Some((sink.clone(), Chosen::Owner)),
        None => crate::profile::env_setting(SINK_SETTING).map(|sink| (sink, Chosen::Enterprise)),
    }
}

/// Sends one profile's audit records to its sink.
pub struct Export {
    sink: Sink,
    /// The sink as set: the progress in `state` is kept under it.
    sink_key: String,
    header: Option<(HeaderName, HeaderValue)>,
    log: PathBuf,
    state: PathBuf,
    trust: PathBuf,
    agent: Account,
    owner: Account,
}

impl Export {
    /// The export `profile` is set to make, by its owner's setting, else the enterprise
    /// default. None: its audit records go nowhere.
    pub fn of(profile: &Profile) -> Result<Option<Self>> {
        let Some((text, chosen)) = chosen(profile) else {
            return Ok(None);
        };
        let sink = Sink::parse(&text)?;
        let header = match (chosen, &profile.config.audit_sink_header) {
            (Chosen::Owner, Some(name)) => {
                let value = profile.audit_sink_header()?.context(
                    "the audit sink's header is missing from the profile's secret store; give \
                     --header again",
                )?;
                Some((header_name(name)?, header_value(&value)?))
            }
            (Chosen::Owner, None) => None,
            (Chosen::Enterprise, _) => crate::profile::env_setting(HEADER_SETTING)
                .map(|header| parse_header(&header))
                .transpose()
                .context("PROOFKIN_AUDIT_SINK_HEADER isn't NAME=VALUE")?,
        };
        let github = profile
            .github_account()
            .map(|(host, login)| ProvenGithub { login, host });
        Ok(Some(Self {
            sink,
            sink_key: text,
            header,
            log: profile.audit_path(),
            state: profile.audit_export_path(),
            trust: profile.trust_path(),
            agent: Account {
                name: profile.name.clone(),
                key: Some(profile.identity()?.public().to_string()),
                github: github.clone(),
                owner: false,
            },
            owner: Account {
                name: profile
                    .config
                    .owner
                    .clone()
                    .unwrap_or_else(|| profile.name.clone()),
                key: None,
                github,
                owner: true,
            },
        }))
    }

    /// Sends the records written since the last send, in order and in parts, and says how
    /// many went. When the sink fails, the rest wait in the audit log for the next try.
    pub async fn send_pending(&self) -> Result<usize> {
        let mut sent = 0;
        loop {
            let (start, events, read) = self.pending()?;
            if read == 0 {
                return Ok(sent);
            }
            let result = if events.is_empty() {
                Ok(())
            } else {
                self.send(&events).await
            };
            self.record_send(start, read, result.as_ref().err())?;
            result.with_context(|| format!("sending audit records to {}", self.sink.shown()))?;
            sent += events.len();
        }
    }

    /// The events after what the sink has: where they start in the log, the events, and the
    /// bytes of whole lines they take.
    fn pending(&self) -> Result<(u64, Vec<Value>, u64)> {
        let start = {
            let _lock = FileLock::acquire(&self.state)?;
            let mut state = read_state(&self.state)?;
            let len = log_len(&self.log)?;
            let progress = match state.sinks.get(&self.sink_key) {
                Some(progress) => progress.clone(),
                None => {
                    // A sink gets the records written from when it was set.
                    let progress = Progress {
                        sent: len,
                        last: None,
                    };
                    state.sinks.insert(self.sink_key.clone(), progress.clone());
                    write_state(&self.state, &state)?;
                    progress
                }
            };
            // A log shorter than what was sent was replaced: all of it is new.
            if progress.sent > len {
                0
            } else {
                progress.sent
            }
        };
        let bytes = read_from(&self.log, start)?;
        let Some(end) = bytes.iter().rposition(|&b| b == b'\n') else {
            return Ok((start, Vec::new(), 0));
        };
        let trust = TrustStore::load(&self.trust).unwrap_or_default();
        let mut events = Vec::new();
        let mut seq = start;
        for line in bytes[..=end].split_inclusive(|&b| b == b'\n') {
            if let Some(event) = self.event(&trust, seq, line.trim_ascii()) {
                events.push(event);
            }
            seq += line.len() as u64;
        }
        Ok((start, events, end as u64 + 1))
    }

    /// The event for the record `line` at `seq` in the log; none for a line that isn't JSON.
    fn event(&self, trust: &TrustStore, seq: u64, line: &[u8]) -> Option<Value> {
        let record: Value = serde_json::from_slice(line).ok()?;
        let requester = serde_json::from_value::<AuditRecord>(record.clone())
            .ok()
            .and_then(|parsed| self.requester(trust, &parsed));
        serde_json::to_value(Event {
            seq,
            agent: &self.agent,
            requester,
            record,
        })
        .ok()
    }

    /// Who asked for what `record` records: the owner, or a peer with the GitHub account it
    /// proved (#1204), as the allowlist has them when the event is sent. An old key a
    /// successor statement replaced goes as its successor while it works as it.
    fn requester(&self, trust: &TrustStore, record: &AuditRecord) -> Option<Account> {
        let (name, key) = match asker(record) {
            Asker::Nobody => return None,
            Asker::Owner => return Some(self.owner.clone()),
            Asker::Peer(name, key) => (name, key),
        };
        if key.is_some_and(|key| self.agent.key == Some(key.to_string())) {
            // This agent itself, as its owner's agent: the boss merging for its owner.
            return Some(self.owner.clone());
        }
        let entry = match key {
            Some(key) => trust.get(&key),
            None => trust.peers.iter().find(|peer| peer.name == name),
        };
        let proven = entry.map(|peer| peer.id).or(key);
        Some(Account {
            name: entry.map_or_else(|| name.to_owned(), |peer| peer.name.clone()),
            key: key.or(entry.map(|peer| peer.id)).map(|key| key.to_string()),
            github: proven.and_then(|id| trust.proven_github(&id)),
            owner: false,
        })
    }

    /// Notes how sending the `read` bytes from `start` went: sent, the sink has them.
    fn record_send(&self, start: u64, read: u64, error: Option<&anyhow::Error>) -> Result<()> {
        let _lock = FileLock::acquire(&self.state)?;
        let mut state = read_state(&self.state)?;
        // Another sink was set meanwhile: it starts where it was set.
        let Some(progress) = state.sinks.get_mut(&self.sink_key) else {
            return Ok(());
        };
        if error.is_none() {
            progress.sent = start + read;
        }
        progress.last = Some(Last {
            at_ms: now_ms(),
            error: error.map(|error| format!("{error:#}")),
        });
        write_state(&self.state, &state)
    }

    async fn send(&self, events: &[Value]) -> Result<()> {
        match &self.sink {
            Sink::File(path) => {
                let path = file_for(path, &self.agent);
                let mut lines = Vec::new();
                for event in events {
                    serde_json::to_writer(&mut lines, event)?;
                    lines.push(b'\n');
                }
                tokio::task::spawn_blocking(move || append(&path, &lines)).await?
            }
            Sink::Syslog { host, port } => {
                let mut frames = Vec::new();
                for event in events {
                    let message = syslog_message(event);
                    frames.extend_from_slice(format!("{} {message}", message.len()).as_bytes());
                }
                tokio::time::timeout(TIMEOUT, async {
                    let mut stream = tokio::net::TcpStream::connect((host.as_str(), *port)).await?;
                    stream.write_all(&frames).await?;
                    stream.shutdown().await
                })
                .await
                .map_err(|_| anyhow!("the syslog server timed out"))?
                .context("could not send to the syslog server")
            }
            Sink::Https(url) => post(url, self.header.as_ref(), events).await,
        }
    }
}

/// The file a `path` sink writes: a folder gets a file per agent, named by its key.
fn file_for(path: &Path, agent: &Account) -> PathBuf {
    let folder = path.is_dir() || path.to_string_lossy().ends_with(['/', '\\']);
    if folder {
        path.join(format!(
            "{}.jsonl",
            agent.key.as_deref().unwrap_or(&agent.name)
        ))
    } else {
        path.to_owned()
    }
}

fn append(path: &Path, lines: &[u8]) -> Result<()> {
    let open = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        file.write_all(lines)?;
        // Not sent until the share has it.
        file.sync_all()
    };
    open().with_context(|| format!("could not write {}", path.display()))
}

/// An RFC 5424 message: the record's time, `proofkin`, and the event as JSON.
fn syslog_message(event: &Value) -> String {
    let at = event["record"]["ts_ms"]
        .as_u64()
        .and_then(|ms| chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64))
        .map_or_else(
            || "-".to_owned(),
            |at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        );
    format!("<{SYSLOG_PRI}>1 {at} - proofkin - audit - {event}")
}

async fn post(
    url: &Url,
    header: Option<&(HeaderName, HeaderValue)>,
    events: &[Value],
) -> Result<()> {
    let builder = crate::workiq::client::http_client_builder(TIMEOUT)?
        .redirect(reqwest::redirect::Policy::none());
    // A sink on this machine must not go through a proxy.
    let builder = if is_loopback(url) {
        builder.no_proxy()
    } else {
        builder
    };
    let client = builder
        .build()
        .context("could not build the audit sink's HTTP client")?;
    let mut request = client
        .post(url.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(events)?);
    if let Some((name, value)) = header {
        request = request.header(name.clone(), value.clone());
    }
    // The URL may hold a key, and the answer anything: neither goes in the error.
    let response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            anyhow!("the audit sink timed out")
        } else if error.is_connect() {
            anyhow!("could not connect to the audit sink")
        } else {
            anyhow!("could not send to the audit sink")
        }
    })?;
    ensure!(
        response.status().is_success(),
        "the audit sink answered HTTP {}",
        response.status().as_u16()
    );
    Ok(())
}

fn header_name(name: &str) -> Result<HeaderName> {
    let name = HeaderName::from_bytes(name.trim().as_bytes())
        .map_err(|_| anyhow!("--header needs NAME=VALUE with a valid HTTP header name"))?;
    ensure!(
        !matches!(
            name.as_str(),
            "content-type" | "content-length" | "host" | "transfer-encoding"
        ),
        "--header can't change the request's content type, length or destination"
    );
    Ok(name)
}

fn header_value(value: &str) -> Result<HeaderValue> {
    ensure!(!value.trim().is_empty(), "--header needs a value after '='");
    let mut value = HeaderValue::from_str(value.trim())
        .map_err(|_| anyhow!("--header needs NAME=VALUE with a valid HTTP header value"))?;
    value.set_sensitive(true);
    Ok(value)
}

fn parse_header(text: &str) -> Result<(HeaderName, HeaderValue)> {
    let (name, value) = text.split_once('=').context("--header needs NAME=VALUE")?;
    Ok((header_name(name)?, header_value(value)?))
}

fn read_state(path: &Path) -> Result<State> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

fn write_state(path: &Path, state: &State) -> Result<()> {
    crate::store::write_atomic(path, &serde_json::to_vec_pretty(state)?)
}

fn log_len(log: &Path) -> Result<u64> {
    match std::fs::metadata(log) {
        Ok(meta) => Ok(meta.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e).with_context(|| format!("reading {}", log.display())),
    }
}

/// Up to [`BATCH_BYTES`] of `log` from `start`, or to the end of the line there if longer.
fn read_from(log: &Path, start: u64) -> Result<Vec<u8>> {
    let mut file = match std::fs::File::open(log) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", log.display())),
    };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    Read::take(&mut file, BATCH_BYTES).read_to_end(&mut bytes)?;
    if !bytes.contains(&b'\n') {
        file.read_to_end(&mut bytes)?;
    }
    Ok(bytes)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Sends `profile`'s audit records written from now on to `sink`, with the `header` an HTTPS
/// sink needs (`NAME=VALUE`, its value kept in the profile's secret store), or with `off`,
/// stops its owner's export. Says what it did.
pub fn configure(profile: &Profile, sink: &str, header: Option<&str>) -> Result<String> {
    let sink = sink.trim();
    if sink.eq_ignore_ascii_case("off") {
        ensure!(
            header.is_none(),
            "--header goes with an HTTPS sink, not with --export off"
        );
        profile.update_audit_sink(|sink, header| {
            *sink = None;
            *header = None;
            Ok(())
        })?;
        profile
            .delete_audit_sink_header()
            .context("could not delete the audit sink's header from the profile's secret store")?;
        let after = match crate::profile::env_setting(SINK_SETTING) {
            Some(default) => format!(
                "; the enterprise default applies: {}",
                Sink::parse(&default).map_or(default, |sink| sink.shown())
            ),
            None => String::new(),
        };
        return Ok(format!(
            "profile '{}': its owner's audit export is off{after}",
            profile.name
        ));
    }
    // A relative path is from here: the agent may run elsewhere.
    let text = if sink.contains("://") {
        sink.to_owned()
    } else {
        std::path::absolute(sink)?.display().to_string()
    };
    let parsed = Sink::parse(&text)?;
    let header = header.map(parse_header).transpose()?;
    ensure!(
        header.is_none() || matches!(parsed, Sink::Https(_)),
        "--header is for an HTTPS sink"
    );
    let same = profile.config.audit_sink.as_deref() == Some(text.as_str());
    match &header {
        Some((_, value)) => profile
            .set_audit_sink_header(value.to_str()?)
            .context("could not save the audit sink's header in the profile's secret store")?,
        // A header for another sink must not go to this one.
        None if !same => profile.delete_audit_sink_header().context(
            "could not delete the old audit sink's header from the profile's secret store",
        )?,
        None => {}
    }
    start(&profile.audit_export_path(), &profile.audit_path(), &text)?;
    profile.update_audit_sink(|sink, name| {
        *sink = Some(text.clone());
        match &header {
            Some((header, _)) => *name = Some(header.as_str().to_owned()),
            None if !same => *name = None,
            None => {}
        }
        Ok(())
    })?;
    let with = header.map_or_else(String::new, |(name, _)| {
        format!(" with the header {name} (its value is in the profile's secret store)")
    });
    Ok(format!(
        "profile '{}': audit records go to {}{with} as they're written, each with this agent's \
         proven account and the requester's",
        profile.name,
        parsed.shown()
    ))
}

/// Starts `sink` at the end of the audit log `log`, unless it's the sink already set: it
/// gets the records written from now on.
fn start(state_path: &Path, log: &Path, sink: &str) -> Result<()> {
    let _lock = FileLock::acquire(state_path)?;
    let mut state = read_state(state_path)?;
    state.sinks.retain(|key, _| key == sink);
    if !state.sinks.contains_key(sink) {
        let progress = Progress {
            sent: log_len(log)?,
            last: None,
        };
        state.sinks.insert(sink.to_owned(), progress);
    }
    write_state(state_path, &state)
}

/// Where `profile`'s audit records go and how sending them went, in words for
/// `proofkin audit`; none when they go nowhere.
pub fn status(profile: &Profile) -> Option<String> {
    let (text, chosen) = chosen(profile)?;
    let by = match chosen {
        Chosen::Owner => "set by its owner",
        Chosen::Enterprise => "the enterprise default, PROOFKIN_AUDIT_SINK",
    };
    let sink = match Sink::parse(&text) {
        Ok(sink) => sink.shown(),
        Err(error) => return Some(format!("export: {text} ({by}) can't be used: {error:#}")),
    };
    let mut line = format!("export: {sink} ({by})");
    let state = read_state(&profile.audit_export_path()).unwrap_or_default();
    let Some(progress) = state.sinks.get(&text) else {
        return Some(line + ": a running agent sends the records written from now on");
    };
    let waiting = waiting(&profile.audit_path(), progress.sent);
    let at = |ms: u64| {
        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64)
            .map_or_else(String::new, |at| {
                at.format("%Y-%m-%d %H:%M:%S UTC").to_string()
            })
    };
    match &progress.last {
        Some(Last {
            at_ms,
            error: Some(error),
        }) => {
            line += &format!(
                ": {waiting} records wait in the audit log; the last try, at {}, failed: {error}",
                at(*at_ms)
            )
        }
        _ if waiting > 0 => line += &format!(": {waiting} records wait to be sent"),
        Some(last) => line += &format!(": all sent, the last at {}", at(last.at_ms)),
        None => line += ": nothing written since it was set",
    }
    Some(line)
}

/// How many records of `log` come after the first `sent` bytes.
fn waiting(log: &Path, sent: u64) -> usize {
    let Ok(bytes) = std::fs::read(log) else {
        return 0;
    };
    let from = if sent as usize > bytes.len() {
        0
    } else {
        sent as usize
    };
    bytes[from..].iter().filter(|&&b| b == b'\n').count()
}

/// Sends `profile`'s audit records to its sink as they're written, for as long as the agent
/// runs. It reads the setting before each send, so a change applies at the next one. While
/// the sink fails, it tries again after 5 seconds, then twice as long each time, up to 5
/// minutes.
pub async fn drive(profile: Profile) {
    type Setting = (
        Option<(String, Chosen)>,
        Option<String>,
        Option<(String, String)>,
    );
    let setting = |profile: &Profile| -> Setting {
        (
            chosen(profile),
            profile.config.audit_sink_header.clone(),
            profile.github_account(),
        )
    };
    let mut made: Option<(Setting, Option<Export>)> = None;
    let mut retry = RETRY;
    let mut failing = false;
    loop {
        if failing {
            tokio::time::sleep(retry).await;
            retry = (retry * 2).min(MAX_RETRY);
        } else {
            // A record this process writes wakes it at once; another process's, within POLL.
            let _ = tokio::time::timeout(POLL, crate::audit::WRITTEN.notified()).await;
            retry = RETRY;
        }
        let profile = profile.reload().unwrap_or_else(|_| profile.clone());
        let now = setting(&profile);
        let changed = made.as_ref().is_none_or(|(had, _)| had != &now);
        // Made again after a failure too: the header's value may have changed.
        if changed || failing {
            match Export::of(&profile) {
                Ok(export) => made = Some((now, export)),
                Err(error) => {
                    if changed {
                        eprintln!("warning: audit records can't be sent: {error:#}");
                    }
                    made = Some((now, None));
                    failing = true;
                    continue;
                }
            }
        }
        let Some((_, Some(export))) = &made else {
            failing = false;
            continue;
        };
        match export.send_pending().await {
            Ok(_) => failing = false,
            Err(error) => {
                if !failing {
                    eprintln!(
                        "warning: {error:#}; the records wait in the audit log and go once it \
                         works"
                    );
                }
                failing = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU16, Ordering};

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State as Shared;
    use axum::http::StatusCode;
    use tokio::io::AsyncReadExt;

    use super::*;
    use crate::audit::{
        AuditEntry, AuditLog, HoldCarried, LimitsRecord, MergeHoldRecord, PeerAccountEvent,
        PeerAccountRecord, PlanActionFrom, PlanPauseEvent, PlanPauseRecord,
    };
    use crate::llm::{Access, LlmTask, Provider};
    use crate::trust::TrustedPeer;

    /// A GitHub account on github.com.
    fn github(login: &str) -> ProvenGithub {
        ProvenGithub {
            login: login.into(),
            host: "github.com".into(),
        }
    }

    /// A worker's audit log and allowlist in `dir`, with its boss, whose entry names the
    /// GitHub account `bob` and which proved `bob-gh`, and an export of it to `sink`.
    fn worker(dir: &Path, boss: EndpointId, sink: Sink) -> Export {
        let entry: TrustedPeer = serde_json::from_value(serde_json::json!({
            "name": "boss", "id": boss.to_string(), "github": "bob", "can_delegate": true,
        }))
        .unwrap();
        let mut trust = TrustStore {
            peers: vec![entry],
            ..TrustStore::default()
        };
        let proof = crate::trust::GithubAccount::parse("bob-gh").unwrap();
        assert!(trust.prove(&boss, &proof, 1));
        trust.save(&dir.join("peers.json")).unwrap();
        let worker = iroh::SecretKey::generate().public().to_string();
        Export {
            sink_key: sink.shown(),
            sink,
            header: None,
            log: dir.join("audit.jsonl"),
            state: dir.join("audit-export.json"),
            trust: dir.join("peers.json"),
            agent: Account {
                name: "worker".into(),
                key: Some(worker),
                github: Some(github("ada")),
                owner: false,
            },
            owner: Account {
                name: "worker".into(),
                key: None,
                github: Some(github("ada")),
                owner: true,
            },
        }
    }

    fn task(log: &AuditLog, boss: &EndpointId, task_id: u64) {
        let task = LlmTask::new(Provider::Copilot, "fix the build");
        let ok: anyhow::Result<String> = Ok("done".into());
        let entry = AuditEntry::new(
            "boss",
            boss,
            task_id,
            &task,
            Some(Access::Full),
            &ok,
            SystemTime::now(),
        );
        log.record(&entry);
    }

    /// #4359: a plan's pause goes with the owner as its requester only when they, or their lead
    /// session, asked for it: another GitHub account or a token has none. So does a step's pause
    /// a resumed run carries over.
    #[test]
    fn a_plan_pause_by_another_account_or_a_token_isnt_the_owners() {
        for (by, from, owners) in [
            ("you", PlanActionFrom::WebUi, true),
            ("lead session \"Fix\"", PlanActionFrom::Lead, true),
            ("peer bob", PlanActionFrom::WebUi, false),
            ("peer bob", PlanActionFrom::Idea, false),
            ("a token", PlanActionFrom::CommandLine, false),
        ] {
            let pause = AuditRecord::PlanPause(PlanPauseRecord {
                ts_ms: 1,
                plan_pause: PlanPauseEvent::Pause,
                by: by.into(),
                from,
                place: None,
                plan: 12,
                run: "run-1".into(),
                step: None,
                held: "no step starts until you resume it".into(),
            });
            let carried = AuditRecord::MergeHold(MergeHoldRecord {
                ts_ms: 2,
                merge_hold: MergeHoldEvent::StepHold,
                by: by.into(),
                from: Some(from),
                run: Some("run-2".into()),
                step: Some("build".into()),
                pull: None,
                carried: Some(HoldCarried {
                    run: "run-1".into(),
                    plan: Some(12),
                }),
            });
            for record in [pause, carried] {
                match asker(&record) {
                    Asker::Owner => assert!(owners, "{record:?}"),
                    Asker::Nobody => assert!(!owners, "{record:?}"),
                    Asker::Peer(..) => panic!("{by}: a GitHub login isn't an allowlist identity"),
                }
            }
        }
    }

    #[tokio::test]
    async fn audit_records_reach_the_sink_with_the_agents_account_and_the_requesters() {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("share");
        std::fs::create_dir(&share).unwrap();
        let boss = iroh::SecretKey::generate().public();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        task(&log, &boss, 1);
        // Set now, it gets the records written from now on.
        let export = worker(dir.path(), boss, Sink::File(share.clone()));
        assert_eq!(export.send_pending().await.unwrap(), 0);
        task(&log, &boss, 2);
        log.record_merge_hold(&MergeHoldRecord {
            ts_ms: 1,
            merge_hold: MergeHoldEvent::Freeze,
            by: "you".into(),
            from: None,
            run: None,
            step: None,
            pull: None,
            carried: None,
        });
        log.record_limits(LimitsRecord {
            ts_ms: 0,
            limits_by: "boss".into(),
            requester: Some(boss),
            limits: Default::default(),
            ranges: Default::default(),
            reset: true,
        });
        assert_eq!(export.send_pending().await.unwrap(), 3);
        assert_eq!(export.send_pending().await.unwrap(), 0, "each is sent once");

        // A folder gets a file per agent, named by its key.
        let file = share.join(format!("{}.jsonl", export.agent.key.as_deref().unwrap()));
        let text = std::fs::read_to_string(file).unwrap();
        let events: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let lines: Vec<Value> = std::fs::read_to_string(log.path())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(events.len(), 3);
        let agent = serde_json::to_value(&export.agent).unwrap();
        assert!(events.iter().all(|event| event["agent"] == agent));
        let ada = serde_json::json!({ "login": "ada", "host": "github.com" });
        assert_eq!(agent["github"], ada);
        // The account the boss proved (#1204), not the one its allowlist entry names.
        let boss_account = serde_json::json!({
            "name": "boss",
            "key": boss.to_string(),
            "github": { "login": "bob-gh", "host": "github.com" },
        });
        assert_eq!(events[0]["requester"], boss_account);
        assert_eq!(events[0]["record"], lines[1]);
        assert_eq!(events[0]["record"]["task_id"], 2);
        let owner = serde_json::json!({ "name": "worker", "github": ada, "owner": true });
        assert_eq!(events[1]["requester"], owner);
        assert_eq!(events[1]["record"], lines[2]);
        assert_eq!(events[2]["requester"], boss_account);
        let seqs: Vec<u64> = events.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
        assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");

        // A syslog server gets them as RFC 5424 messages, with both accounts.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await.unwrap();
            String::from_utf8(bytes).unwrap()
        });
        let mut syslog = worker(
            dir.path(),
            boss,
            Sink::parse(&format!("syslog://127.0.0.1:{port}")).unwrap(),
        );
        syslog.agent = export.agent.clone();
        assert_eq!(syslog.send_pending().await.unwrap(), 0);
        task(&log, &boss, 3);
        assert_eq!(syslog.send_pending().await.unwrap(), 1);
        let frames = received.await.unwrap();
        let (length, message) = frames.split_once(' ').unwrap();
        assert_eq!(length.parse::<usize>().unwrap(), message.len());
        assert!(message.starts_with("<110>1 "), "{message}");
        let (_, json) = message.split_once(" proofkin - audit - ").unwrap();
        let event: Value = serde_json::from_str(json).unwrap();
        assert_eq!(
            (&event["agent"], &event["requester"]),
            (&agent, &boss_account)
        );
        assert_eq!(event["record"]["task_id"], 3);
    }

    #[tokio::test]
    async fn a_peers_account_proof_and_pause_go_with_that_peer_as_the_requester() {
        let dir = tempfile::tempdir().unwrap();
        let boss = iroh::SecretKey::generate().public();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let file = dir.path().join("events.jsonl");
        let export = worker(dir.path(), boss, Sink::File(file.clone()));
        assert_eq!(export.send_pending().await.unwrap(), 0);
        let suspended = "GitHub reports github.com/bob-gh suspended";
        for (peer_account, reason) in [
            (PeerAccountEvent::Proven, None),
            (PeerAccountEvent::Paused, Some(suspended.to_owned())),
        ] {
            log.record_peer_account(PeerAccountRecord {
                ts_ms: 0,
                peer_account,
                peer: "boss".into(),
                peer_id: boss,
                account: Some("github.com/bob-gh".into()),
                reason,
            });
        }
        // Paused, its allowlist entry keeps no grants, but it is still the boss.
        let mut trust = TrustStore::load(&export.trust).unwrap();
        assert!(trust.hold(&boss, suspended, 1));
        trust.save(&export.trust).unwrap();
        assert_eq!(export.send_pending().await.unwrap(), 2);

        let events: Vec<Value> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let kinds: Vec<_> = events
            .iter()
            .map(|event| event["record"]["peer_account"].as_str())
            .collect();
        assert_eq!(kinds, [Some("proven"), Some("paused")]);
        let boss_account = serde_json::json!({
            "name": "boss",
            "key": boss.to_string(),
            "github": { "login": "bob-gh", "host": "github.com" },
        });
        assert!(
            events
                .iter()
                .all(|event| event["requester"] == boss_account),
            "{events:#?}"
        );
    }

    #[derive(Default)]
    struct Ingest {
        status: AtomicU16,
        bodies: std::sync::Mutex<Vec<Vec<Value>>>,
    }

    async fn receive(Shared(sink): Shared<Arc<Ingest>>, body: Bytes) -> StatusCode {
        sink.bodies
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap());
        StatusCode::from_u16(sink.status.load(Ordering::Relaxed)).unwrap()
    }

    #[tokio::test]
    async fn a_failing_sink_keeps_the_records_and_sends_them_once_it_works() {
        let dir = tempfile::tempdir().unwrap();
        let boss = iroh::SecretKey::generate().public();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));
        let sink = Arc::new(Ingest::default());
        sink.status.store(503, Ordering::Relaxed);
        let app = Router::new().fallback(receive).with_state(sink.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/ingest", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let export = worker(dir.path(), boss, Sink::parse(&url).unwrap());
        assert_eq!(export.send_pending().await.unwrap(), 0);

        task(&log, &boss, 1);
        task(&log, &boss, 2);
        let error = export.send_pending().await.unwrap_err();
        assert!(format!("{error:#}").contains("HTTP 503"), "{error:#}");
        // Kept: the sink still lacks them, and the next try sends them again.
        assert!(export.send_pending().await.is_err());
        let state = read_state(&export.state).unwrap();
        let progress = &state.sinks[&export.sink_key];
        assert_eq!(progress.sent, 0);
        assert!(progress.last.as_ref().unwrap().error.is_some());
        assert_eq!(waiting(&export.log, progress.sent), 2);

        // It works again: what waited goes, with what was written meanwhile, in order.
        task(&log, &boss, 3);
        sink.status.store(200, Ordering::Relaxed);
        assert_eq!(export.send_pending().await.unwrap(), 3);
        assert_eq!(export.send_pending().await.unwrap(), 0);
        let bodies = sink.bodies.lock().unwrap();
        assert_eq!(bodies.len(), 3);
        let ids = |body: &Vec<Value>| -> Vec<u64> {
            body.iter()
                .map(|event| event["record"]["task_id"].as_u64().unwrap())
                .collect()
        };
        assert_eq!(ids(&bodies[0]), [1, 2]);
        assert_eq!(ids(&bodies[2]), [1, 2, 3]);
        assert_eq!(bodies[2][0]["requester"]["github"]["login"], "bob-gh");
        assert_eq!(bodies[2][0]["agent"]["github"]["login"], "ada");
        let state = read_state(&export.state).unwrap();
        assert_eq!(waiting(&export.log, state.sinks[&export.sink_key].sent), 0);
    }

    #[test]
    fn sinks_are_https_syslog_or_an_absolute_path() {
        let https = Sink::parse("https://logs.example.com/ingest?key=secret").unwrap();
        assert_eq!(https.shown(), "https://logs.example.com/ingest?…");
        assert_eq!(
            Sink::parse("syslog://logs.example.com").unwrap(),
            Sink::Syslog {
                host: "logs.example.com".into(),
                port: 514,
            }
        );
        assert!(Sink::parse("http://127.0.0.1:8080/ingest").is_ok());
        for refused in [
            "http://logs.example.com/ingest",
            "https://user:pass@logs.example.com/",
            "ftp://logs.example.com/",
            "relative/audit.jsonl",
            "",
        ] {
            assert!(Sink::parse(refused).is_err(), "{refused}");
        }
        let folder = std::env::temp_dir();
        assert_eq!(
            Sink::parse(&folder.display().to_string()).unwrap(),
            Sink::File(folder)
        );
    }
}
