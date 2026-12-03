//! Opt-in OTLP/HTTP export from the audits of an owner's deployed agents. The wire
//! payloads explicitly select fields; neither audit entries nor tasks are serialized.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{DateTime, Utc};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::audit::{AuditEntry, Outcome};
use crate::factory::metrics::{self, VersionMetrics, WorkerAudit};
use crate::factory::store::{FactoryStore, read_json, write_json};
use crate::profile::Profile;
use crate::store::FileLock;
use crate::workiq::client::http_client_builder;

const DEFAULT_EVERY: u64 = 60;
const MIN_EVERY: u64 = 10;
const MAX_EVERY: u64 = 3600;
const EVERY_ERROR: &str = "--every must be from 10s to 3600s (for example, 60s or 5m)";
const SPAN_LAG_MS: u64 = 10_000;
const MAX_SPANS: usize = 1_000;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
struct Cursor {
    sent_through_ms: u64,
    // Set only when the batch limit cuts through spans with the same end time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent_through_span_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Last {
    at_ms: u64,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct Setting {
    endpoint: Option<String>,
    every_secs: u64,
    header: Option<String>,
    #[serde(flatten)]
    cursor: Cursor,
    last: Option<Last>,
}

impl Default for Setting {
    fn default() -> Self {
        Self {
            endpoint: None,
            every_secs: DEFAULT_EVERY,
            header: None,
            cursor: Cursor::default(),
            last: None,
        }
    }
}

fn settings_path(owner: &Profile) -> PathBuf {
    FactoryStore::of(owner).root().join("telemetry.json")
}

fn load(path: &Path) -> Result<Setting> {
    let setting: Setting = read_json(path)
        .map_err(|_| anyhow!("could not read telemetry.json; check the factory's settings file"))?
        .unwrap_or_default();
    ensure!(
        (MIN_EVERY..=MAX_EVERY).contains(&setting.every_secs),
        EVERY_ERROR
    );
    Ok(setting)
}

fn is_loopback_endpoint(url: &Url) -> bool {
    matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
}

fn collector_base(url: &Url) -> &str {
    url.as_str().trim_end_matches('/')
}

fn parse_endpoint(input: &str) -> Result<Url> {
    ensure!(
        input.chars().count() <= 2048,
        "the collector URL must be at most 2,048 characters"
    );
    let invalid = || anyhow!("give a valid HTTPS collector base URL, or HTTP to loopback");
    let (_, rest) = input.split_once(':').ok_or_else(invalid)?;
    let authority = rest
        .strip_prefix("//")
        .ok_or_else(invalid)?
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    ensure!(
        !authority.is_empty()
            && !input
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace() || ch == '\\'),
        invalid()
    );
    ensure!(
        !authority.contains('@'),
        "the collector URL cannot have a user name or password"
    );
    let url = Url::parse(input).map_err(|_| invalid())?;
    match (url.scheme(), url.host_str()) {
        ("https", Some(_)) => {}
        ("http", _) if is_loopback_endpoint(&url) => {}
        ("http", _) => {
            bail!("HTTP collectors must use 127.0.0.1, [::1] or localhost; use HTTPS otherwise")
        }
        _ => return Err(invalid()),
    }
    ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "the collector base URL cannot have a query or fragment"
    );
    Ok(url)
}

fn parse_every(text: &str) -> Result<u64> {
    let secs = crate::plan::parse_timeout(text).map_err(|_| anyhow!(EVERY_ERROR))?;
    ensure!((MIN_EVERY..=MAX_EVERY).contains(&secs), EVERY_ERROR);
    Ok(secs)
}

fn header_name(name: &str) -> Result<HeaderName> {
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| anyhow!("--header needs NAME=VALUE with a valid HTTP header name"))?;
    ensure!(
        !matches!(
            name.as_str(),
            "content-type" | "content-length" | "host" | "transfer-encoding"
        ),
        "--header cannot change the collector request's content type, length or destination"
    );
    Ok(name)
}

fn header_value(value: &str) -> Result<HeaderValue> {
    ensure!(
        !value.trim().is_empty(),
        "--header needs a nonempty value after '='"
    );
    let mut value = HeaderValue::from_str(value)
        .map_err(|_| anyhow!("--header needs NAME=VALUE with a valid HTTP header value"))?;
    value.set_sensitive(true);
    Ok(value)
}

fn parse_header(input: &str) -> Result<(HeaderName, &str)> {
    let (name, value) = input.split_once('=').context("--header needs NAME=VALUE")?;
    let name = header_name(name)?;
    header_value(value)?;
    Ok((name, value.trim()))
}

fn require_owner(owner: &Profile) -> Result<()> {
    ensure!(
        owner.config.owner.is_none(),
        "configure factory telemetry on the owner's profile, not a worker"
    );
    Ok(())
}

pub(super) fn configure(
    owner: &Profile,
    endpoint: Option<&str>,
    header: Option<&str>,
    every: Option<&str>,
) -> Result<Option<String>> {
    require_owner(owner)?;
    let new_base = endpoint.map(parse_endpoint).transpose()?;
    let path = settings_path(owner);
    let _lock = FileLock::acquire(&path)?;
    let mut setting = load(&path)?;
    ensure!(
        new_base.is_some() || setting.endpoint.is_some(),
        "factory telemetry is off; turn the export on first with --endpoint URL"
    );
    let every_secs = every.map(parse_every).transpose()?;
    let header = header.map(parse_header).transpose()?;
    let mut notice = None;
    if let Some((name, value)) = header {
        // A failed settings write must not send a new secret to an old endpoint.
        if setting.header.is_some() && setting.endpoint.is_some() {
            let previous_endpoint = setting.endpoint.take();
            write_json(&path, &setting)?;
            setting.endpoint = previous_endpoint;
        }
        owner.set_telemetry_header(value).map_err(|_| {
            anyhow!("could not save the collector header in the profile's secret store")
        })?;
        setting.header = Some(name.as_str().to_owned());
    } else if let Some(base) = &new_base
        && let Some(old_header) = setting.header.as_deref()
        && !setting.endpoint.as_deref().is_some_and(|old| {
            parse_endpoint(old).is_ok_and(|old| collector_base(&old) == collector_base(base))
        })
    {
        delete_header(owner)?;
        let name =
            header_name(old_header).map_or_else(|_| String::new(), |name| format!(" {name}"));
        notice = Some(format!(
            "the header{name} was for the old collector and is deleted; give --header again if the new one needs it"
        ));
        setting.header = None;
    }
    if let Some(endpoint) = endpoint {
        setting.endpoint = Some(endpoint.to_owned());
    }
    if let Some(every_secs) = every_secs {
        setting.every_secs = every_secs;
    }
    write_json(&path, &setting)?;
    Ok(notice)
}

fn delete_header(owner: &Profile) -> Result<()> {
    owner.delete_telemetry_header().map_err(|_| {
        anyhow!("could not delete the collector header from the profile's secret store")
    })
}

pub(super) fn disable(owner: &Profile) -> Result<()> {
    require_owner(owner)?;
    let path = settings_path(owner);
    let _lock = FileLock::acquire(&path)?;
    let mut setting = load(&path)?;
    setting.endpoint = None;
    setting.header = None;
    write_json(&path, &setting)?;
    delete_header(owner)
}

fn safe_endpoint(endpoint: &str) -> String {
    crate::redact::redact(endpoint).0
}

pub(super) fn show(owner: &Profile) -> Result<()> {
    require_owner(owner)?;
    let setting = load(&settings_path(owner))?;
    if let Some(endpoint) = setting.endpoint {
        parse_endpoint(&endpoint)?;
        println!(
            "factory telemetry: {} every {}s",
            safe_endpoint(&endpoint),
            setting.every_secs
        );
        if let Some(header) = setting.header {
            println!(
                "  header: {} (value in the secret store)",
                header_name(&header)?
            );
        }
    } else {
        println!("factory telemetry is off");
    }
    if let Some(last) = setting.last {
        let at = i64::try_from(last.at_ms)
            .ok()
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_else(|| "unknown time".to_owned());
        let result = if last.ok { "sent" } else { "failed" };
        match last.reason {
            Some(reason) => println!("  last export: {at} ({result}: {reason})"),
            None => println!("  last export: {at} ({result})"),
        }
    } else {
        println!("  last export: never");
    }
    Ok(())
}

type Audits = BTreeMap<String, Vec<WorkerAudit>>;
type CollectorHeader = (HeaderName, HeaderValue);

fn gather(owner: &Profile) -> Result<Audits> {
    let store = FactoryStore::of(owner);
    let mut agents = BTreeMap::new();
    for name in store.names()? {
        if let Some(state) = store.state(&name)?
            && !state.deployments.is_empty()
        {
            let audits = metrics::worker_audits(owner, &state)?;
            agents.insert(state.name, audits);
        }
    }
    Ok(agents)
}

fn collector_header(owner: &Profile, setting: &Setting) -> Result<Option<CollectorHeader>> {
    let Some(name) = setting.header.as_deref() else {
        return Ok(None);
    };
    let value = owner
        .telemetry_header()
        .map_err(|_| {
            anyhow!("could not read the collector header from the profile's secret store")
        })?
        .context(
            "the collector header is missing from the profile's secret store; set --header again",
        )?;
    Ok(Some((header_name(name)?, header_value(&value)?)))
}

pub(super) struct Sent {
    pub points: usize,
    pub spans: usize,
}

pub(super) async fn export(owner: &Profile) -> Result<Option<Sent>> {
    export_with(owner, Utc::now, gather).await
}

async fn export_with(
    owner: &Profile,
    clock: impl Fn() -> DateTime<Utc> + Copy + Send + 'static,
    read_audits: impl FnOnce(&Profile) -> Result<Audits> + Send + 'static,
) -> Result<Option<Sent>> {
    require_owner(owner)?;
    let profile = owner.clone();
    let path = settings_path(owner);
    let load_path = path.clone();
    // Disk reads and waiting for another process's export should not block the agent.
    let loaded = tokio::task::spawn_blocking(move || {
        let lock = FileLock::acquire(&load_path)?;
        let setting = load(&load_path)?;
        let Some(endpoint) = setting.endpoint.as_deref() else {
            return Ok::<_, anyhow::Error>(None);
        };
        let ready = (|| {
            let base = parse_endpoint(endpoint)?;
            let header = collector_header(&profile, &setting)?;
            // Measure the settling window before reading any worker's audit.
            let now = clock();
            let audits =
                read_audits(&profile).context("could not read the deployed agents' audits")?;
            let payloads = build_payloads(&profile.name, &audits, &setting.cursor, now);
            Ok::<_, anyhow::Error>((base, header, payloads))
        })();
        Ok(Some((lock, setting, ready)))
    })
    .await??;
    let Some((_lock, mut setting, ready)) = loaded else {
        return Ok(None);
    };
    // Keep the lock until both requests and the cursor write are done, even for --now.
    let result = async {
        let (base, header, payloads) = ready?;
        send(&base, header.as_ref(), &payloads).await?;
        setting.cursor = payloads.cursor;
        Ok::<_, anyhow::Error>(payloads.sent)
    }
    .await;
    setting.last = Some(Last {
        at_ms: millis(clock()),
        ok: result.is_ok(),
        reason: result.as_ref().err().map(ToString::to_string),
    });
    write_json(&path, &setting)?;
    result.map(Some).with_context(|| {
        setting
            .endpoint
            .as_deref()
            .filter(|url| parse_endpoint(url).is_ok())
            .map_or_else(|| "factory telemetry collector".to_owned(), safe_endpoint)
    })
}

/// Rechecks the setting while the agent runs, including when export is off. The last
/// attempt (whether it worked or not) starts the next interval.
pub async fn drive(owner: Profile) {
    let path = settings_path(&owner);
    let poll = Duration::from_secs(MIN_EVERY);
    let mut failing = false;
    loop {
        let result = match load(&path) {
            Ok(setting) if setting.endpoint.is_none() => Ok(()),
            Ok(setting) => {
                if let Some(last) = setting.last {
                    let elapsed =
                        Duration::from_millis(millis(Utc::now()).saturating_sub(last.at_ms));
                    let wait = Duration::from_secs(setting.every_secs).saturating_sub(elapsed);
                    if !wait.is_zero() {
                        if last.ok {
                            failing = false;
                        }
                        tokio::time::sleep(wait.min(poll)).await;
                        continue;
                    }
                }
                export(&owner).await.map(|_| ())
            }
            Err(error) => Err(error),
        };
        if let Err(error) = &result
            && !failing
        {
            eprintln!("factory telemetry export failed: {error:#}");
        }
        failing = result.is_err();
        tokio::time::sleep(poll).await;
    }
}

struct Payloads {
    metrics: Value,
    traces: Option<Value>,
    cursor: Cursor,
    sent: Sent,
}

fn build_payloads(owner: &str, agents: &Audits, cursor: &Cursor, now: DateTime<Utc>) -> Payloads {
    let resource = json!({"attributes": [
        string_attr("service.name", "proofkin"),
        string_attr("service.version", env!("CARGO_PKG_VERSION")),
        string_attr("proofkin.owner", owner),
    ]});
    let scope = json!({"name": "proofkin.factory"});
    let (points, metrics) = metric_payload(agents, now);
    let (spans, cursor) = trace_batch(agents, cursor, millis(now));
    let sent = Sent {
        points,
        spans: spans.len(),
    };
    Payloads {
        metrics: json!({"resourceMetrics": [{
            "resource": resource, "scopeMetrics": [{"scope": scope, "metrics": metrics}],
        }]}),
        traces: (!spans.is_empty()).then(|| {
            json!({"resourceSpans": [{
                "resource": resource, "scopeSpans": [{"scope": scope, "spans": spans}],
            }]})
        }),
        cursor,
        sent,
    }
}

async fn send(base: &Url, header: Option<&CollectorHeader>, payloads: &Payloads) -> Result<()> {
    let builder =
        http_client_builder(Duration::from_secs(10))?.redirect(reqwest::redirect::Policy::none());
    // Loopback collectors are local to this machine and must not go through a proxy.
    let builder = if is_loopback_endpoint(base) {
        builder.no_proxy()
    } else {
        builder
    };
    let http = builder
        .build()
        .context("could not build the collector's HTTP client")?;
    post(&http, base, header, "metrics", &payloads.metrics).await?;
    if let Some(traces) = &payloads.traces {
        post(&http, base, header, "traces", traces).await?;
    }
    Ok(())
}

async fn post(
    http: &Client,
    base: &Url,
    header: Option<&CollectorHeader>,
    signal: &str,
    body: &Value,
) -> Result<()> {
    let url = format!("{}/v1/{signal}", collector_base(base));
    let mut request = http
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .body(serde_json::to_vec(body)?);
    if let Some((name, value)) = header {
        request = request.header(name.clone(), value.clone());
    }
    // Neither request diagnostics nor the response body belong in the settings or logs.
    let response = request.send().await.map_err(|error| {
        if error.is_timeout() {
            anyhow!("the collector timed out sending {signal}")
        } else if error.is_connect() {
            anyhow!("could not connect to the collector to send {signal}")
        } else {
            anyhow!("could not send {signal} to the collector")
        }
    })?;
    ensure!(
        response.status().is_success(),
        "collector returned HTTP {} for {signal}",
        response.status().as_u16()
    );
    Ok(())
}

fn millis(time: DateTime<Utc>) -> u64 {
    u64::try_from(time.timestamp_millis()).unwrap_or_default()
}

fn nanos(ms: u64) -> String {
    ms.saturating_mul(1_000_000).to_string()
}

fn string_attr(key: &str, val: &str) -> Value {
    json!({"key": key, "value": {"stringValue": val}})
}

fn int_attr(key: &str, val: u64) -> Value {
    json!({"key": key, "value": {"intValue": val.min(i64::MAX as u64).to_string()}})
}

fn release_attrs(agent: &str, version: &str) -> Vec<Value> {
    vec![
        string_attr("proofkin.agent", agent),
        string_attr("proofkin.agent.version", version),
    ]
}

fn refusal_label(reason: Option<&str>) -> &'static str {
    // The audit stores fixed codes, but do not copy any unfamiliar text out of it.
    match reason {
        Some("budget") => "budget",
        Some("canary") => "canary",
        Some("stopped") => "stopped",
        Some("release") => "release",
        _ => "other",
    }
}

fn tasks<'a>(
    agent: &str,
    audits: &'a [WorkerAudit],
) -> impl Iterator<Item = (&'a str, &'a str, &'a AuditEntry)> {
    let prefix = format!("{agent}@");
    audits
        .iter()
        .flat_map(|audit| {
            audit
                .entries
                .iter()
                .map(|entry| (audit.worker.as_str(), entry))
        })
        .filter_map(move |(worker, entry)| {
            let version = entry.agent.as_deref()?.strip_prefix(prefix.as_str())?;
            Some((worker, version, entry))
        })
}

#[derive(Default)]
struct Totals {
    first_ms: Option<u64>,
    attempts: u64,
    passed: u64,
    failed: u64,
}

impl Totals {
    fn add(&mut self, entry: &AuditEntry) {
        self.first_ms = Some(
            self.first_ms
                .map_or(entry.ts_ms, |first| first.min(entry.ts_ms)),
        );
        if entry.outcome != Outcome::Refused {
            self.attempts += u64::from(entry.attempts.unwrap_or_default());
            if let Some(checks) = entry.checks {
                self.passed += u64::from(checks.passed);
                self.failed += u64::from(checks.total.saturating_sub(checks.passed));
            }
        }
    }
}

enum Number {
    Int(u64),
    Double(f64),
}

type MetricPoints = BTreeMap<(&'static str, &'static str, bool), Vec<Value>>;

struct ReleasePoints<'a> {
    metrics: &'a mut MetricPoints,
    agent: &'a str,
    version: &'a str,
    now_ms: u64,
    first_ms: Option<u64>,
}

impl ReleasePoints<'_> {
    fn add(
        &mut self,
        name: &'static str,
        unit: &'static str,
        number: Number,
        labels: &[(&str, &str)],
    ) {
        let mut attributes = release_attrs(self.agent, self.version);
        attributes.extend(labels.iter().map(|(key, val)| string_attr(key, val)));
        let mut point = json!({"attributes": attributes, "timeUnixNano": nanos(self.now_ms)});
        match number {
            Number::Int(int) if i64::try_from(int).is_ok() => {
                point["asInt"] = json!(int.to_string())
            }
            // OTLP's integer point is signed; a double can still carry a larger provider total.
            Number::Int(int) => point["asDouble"] = json!(int as f64),
            Number::Double(double) => point["asDouble"] = json!(double),
        }
        if let Some(first_ms) = self.first_ms {
            point["startTimeUnixNano"] = json!(nanos(first_ms));
        }
        self.metrics
            .entry((name, unit, self.first_ms.is_some()))
            .or_default()
            .push(point);
    }

    fn cumulative(&mut self, totals: &Totals, version: &VersionMetrics) {
        for (outcome, count) in [
            ("done", version.done),
            ("failed", version.failed),
            ("cancelled", version.cancelled),
        ] {
            self.add(
                "tasks",
                "{task}",
                Number::Int(count as u64),
                &[("proofkin.outcome", outcome)],
            );
        }
        let mut refusals = BTreeMap::new();
        for (reason, count) in &version.refused_by {
            *refusals.entry(refusal_label(Some(reason))).or_insert(0) += count;
        }
        for (reason, count) in refusals {
            self.add(
                "tasks",
                "{task}",
                Number::Int(count as u64),
                &[
                    ("proofkin.outcome", "refused"),
                    ("proofkin.refused_by", reason),
                ],
            );
        }
        self.add("attempts", "{attempt}", Number::Int(totals.attempts), &[]);
        for (result, count) in [("passed", totals.passed), ("failed", totals.failed)] {
            self.add(
                "checks",
                "{check}",
                Number::Int(count),
                &[("proofkin.check.result", result)],
            );
        }
        for (model, count) in &version.models {
            self.add(
                "model.tasks",
                "{task}",
                Number::Int(*count as u64),
                &[("gen_ai.response.model", model)],
            );
        }
        let usage = &version.usage;
        for (name, unit, value) in [
            (
                "usage.input_tokens",
                "{token}",
                usage.input_tokens.map(Number::Int),
            ),
            (
                "usage.cached_input_tokens",
                "{token}",
                usage.cached_input_tokens.map(Number::Int),
            ),
            (
                "usage.output_tokens",
                "{token}",
                usage.output_tokens.map(Number::Int),
            ),
            (
                "usage.premium_requests",
                "{request}",
                usage.premium_requests.map(Number::Double),
            ),
            ("usage.cost_usd", "USD", usage.cost_usd.map(Number::Double)),
        ] {
            if let Some(value) = value {
                self.add(name, unit, value, &[]);
            }
        }
    }

    fn daily(&mut self, version: &VersionMetrics) {
        if version.tasks > version.refused {
            for (quantile, secs) in [("0.5", version.p50_secs), ("0.95", version.p95_secs)] {
                self.add(
                    "task.duration",
                    "s",
                    Number::Double(secs),
                    &[("proofkin.quantile", quantile)],
                );
            }
        }
        if let Some(rate) = version.check_pass_rate {
            self.add("checks.pass_rate", "1", Number::Double(rate), &[]);
        }
    }
}

fn metric_payload(agents: &Audits, now: DateTime<Utc>) -> (usize, Vec<Value>) {
    let now_ms = millis(now);
    let mut points = MetricPoints::new();
    for (agent, audits) in agents {
        let mut totals: BTreeMap<&str, Totals> = BTreeMap::new();
        for (_, version, entry) in tasks(agent, audits) {
            totals.entry(version).or_default().add(entry);
        }
        let entries = || audits.iter().flat_map(|audit| &audit.entries);
        for release in metrics::of_entries(agent, entries(), DateTime::UNIX_EPOCH).versions {
            let total = &totals[release.version.as_str()];
            ReleasePoints {
                metrics: &mut points,
                agent,
                version: &release.version,
                now_ms,
                first_ms: total.first_ms,
            }
            .cumulative(total, &release);
        }
        let since = now - chrono::Duration::days(1);
        let recent = entries().filter(|entry| entry.ts_ms <= now_ms);
        for release in metrics::of_entries(agent, recent, since).versions {
            ReleasePoints {
                metrics: &mut points,
                agent,
                version: &release.version,
                now_ms,
                first_ms: None,
            }
            .daily(&release);
        }
    }
    let count = points.values().map(Vec::len).sum();
    let metrics = points
        .into_iter()
        .map(|((name, unit, cumulative), data)| {
            let mut metric = json!({"name": format!("proofkin.factory.{name}"), "unit": unit});
            if cumulative {
                metric["sum"] =
                    json!({"aggregationTemporality": 2, "isMonotonic": true, "dataPoints": data});
            } else {
                metric["gauge"] = json!({"dataPoints": data});
            }
            metric
        })
        .collect();
    (count, metrics)
}

struct Span<'a> {
    agent: &'a str,
    version: &'a str,
    worker: &'a str,
    entry: &'a AuditEntry,
    end_ms: u64,
    trace_id: String,
    span_id: String,
}

impl Span<'_> {
    fn json(&self) -> Value {
        let entry = self.entry;
        let refused_by = refusal_label(entry.refused_by.as_deref());
        let (outcome, status) = match entry.outcome {
            Outcome::Done => ("done", json!({"code": 1})),
            Outcome::Failed => ("failed", json!({"code": 2, "message": "failed"})),
            Outcome::Cancelled => ("cancelled", json!({"code": 0})),
            Outcome::Refused => (
                "refused",
                json!({"code": 2, "message": format!("refused by {refused_by}")}),
            ),
        };
        let mut attributes = release_attrs(self.agent, self.version);
        attributes.extend([
            string_attr("proofkin.worker", self.worker),
            string_attr("proofkin.outcome", outcome),
            string_attr("proofkin.provider", &entry.provider.to_string()),
            int_attr(
                "proofkin.attempts",
                u64::from(entry.attempts.unwrap_or_default()),
            ),
            int_attr("proofkin.prompt.chars", entry.prompt_chars as u64),
        ]);
        if entry.outcome == Outcome::Refused {
            attributes.push(string_attr("proofkin.refused_by", refused_by));
        }
        if let Some(model) = &entry.model {
            attributes.push(string_attr("gen_ai.response.model", model));
        }
        if let Some(checks) = entry.checks {
            attributes.push(int_attr("proofkin.checks.passed", u64::from(checks.passed)));
            attributes.push(int_attr("proofkin.checks.total", u64::from(checks.total)));
        }
        if let Some(usage) = &entry.usage {
            if let Some(tokens) = usage.input_tokens {
                attributes.push(int_attr("gen_ai.usage.input_tokens", tokens));
            }
            if let Some(tokens) = usage.output_tokens {
                attributes.push(int_attr("gen_ai.usage.output_tokens", tokens));
            }
        }
        json!({
            "traceId": self.trace_id, "spanId": self.span_id,
            "name": "proofkin.factory.task", "kind": 1,
            "startTimeUnixNano": nanos(entry.ts_ms), "endTimeUnixNano": nanos(self.end_ms),
            "status": status, "attributes": attributes,
        })
    }
}

fn trace_batch(agents: &Audits, cursor: &Cursor, now_ms: u64) -> (Vec<Value>, Cursor) {
    let stable_through = now_ms.saturating_sub(SPAN_LAG_MS);
    let mut spans = Vec::new();
    for (agent, audits) in agents {
        for (worker, version, entry) in tasks(agent, audits) {
            let end_ms = entry.ts_ms.saturating_add(entry.duration_ms);
            if end_ms < cursor.sent_through_ms || end_ms > stable_through {
                continue;
            }
            let hash = Sha256::digest(
                format!(
                    "{worker}|{}|{}|{}",
                    entry.peer_id, entry.task_id, entry.ts_ms
                )
                .as_bytes(),
            );
            let span_id = data_encoding::HEXLOWER.encode(&hash[16..24]);
            if end_ms == cursor.sent_through_ms
                && cursor
                    .sent_through_span_id
                    .as_ref()
                    .is_none_or(|last| &span_id <= last)
            {
                continue;
            }
            let trace_id = data_encoding::HEXLOWER.encode(&hash[..16]);
            spans.push(Span {
                agent,
                version,
                worker,
                entry,
                end_ms,
                trace_id,
                span_id,
            });
        }
    }
    spans.sort_unstable_by(|left, right| {
        (left.end_ms, &left.span_id).cmp(&(right.end_ms, &right.span_id))
    });
    let count = spans.len().min(MAX_SPANS);
    let batch = &spans[..count];
    let cursor = batch.last().map_or_else(
        || cursor.clone(),
        |last| Cursor {
            sent_through_ms: last.end_ms,
            sent_through_span_id: spans
                .get(count)
                .filter(|next| next.end_ms == last.end_ms)
                .map(|_| last.span_id.clone()),
        },
    );
    (batch.iter().map(Span::json).collect(), cursor)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU16, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::SystemTime;

    use axum::Router;
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, Method, StatusCode, Uri, header::LOCATION};

    use super::*;
    use crate::audit::CheckTally;
    use crate::llm::{Access, LlmTask, Provider, Usage};

    const NOW_MS: u64 = 1_800_000_000_000;
    const OLD_MS: u64 = NOW_MS - 2 * 86_400_000;
    const RECENT_MS: u64 = NOW_MS - 100_000;
    const HTTP: &str = "http://";
    const HTTPS: &str = "https://";
    const PROMPT: &str = "private question for the model";
    const OUTPUT: &str = "private answer from the model";
    const ERROR: &str = "distinctive private model failure";
    const FOLDER: &str = "private workspace folder";
    const TEST_KEY: &str = "collector-test-value==";

    struct Request {
        path: String,
        method: Method,
        headers: HeaderMap,
        body: Bytes,
    }

    struct Collector {
        requests: Mutex<Vec<Request>>,
        traces_status: AtomicU16,
    }

    impl Collector {
        fn take_requests(&self) -> Vec<Request> {
            std::mem::take(&mut *self.requests.lock().unwrap())
        }

        fn respond_to_traces_with(&self, status: StatusCode) {
            self.traces_status.store(status.as_u16(), Ordering::Relaxed);
        }
    }

    async fn receive(
        State(collector): State<Arc<Collector>>,
        uri: Uri,
        method: Method,
        headers: HeaderMap,
        body: Bytes,
    ) -> (StatusCode, [(HeaderName, &'static str); 1], &'static str) {
        let path = uri.path().to_owned();
        let status = if path.ends_with("/v1/traces") {
            StatusCode::from_u16(collector.traces_status.load(Ordering::Relaxed)).unwrap()
        } else {
            StatusCode::OK
        };
        collector.requests.lock().unwrap().push(Request {
            path,
            method,
            headers,
            body,
        });
        (
            status,
            [(LOCATION, "/unexpected")],
            if status.is_success() { "" } else { TEST_KEY },
        )
    }

    async fn collector() -> (Arc<Collector>, String) {
        let collector = Arc::new(Collector {
            requests: Mutex::default(),
            traces_status: AtomicU16::new(200),
        });
        let app = Router::new()
            .fallback(receive)
            .with_state(collector.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("{HTTP}{}/collector/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (collector, endpoint)
    }

    fn at(ms: u64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(ms as i64).unwrap()
    }

    fn entry(version: &str, outcome: Outcome, ts: u64, duration: u64, task_id: u64) -> AuditEntry {
        let mut task = LlmTask::new(Provider::Copilot, PROMPT);
        task.share = Some(FOLDER.to_owned());
        task.agent = Some(format!("fin@{version}"));
        let peer = iroh::SecretKey::generate().public();
        let result = if outcome == Outcome::Failed {
            Err(anyhow!(ERROR))
        } else {
            Ok(OUTPUT.to_owned())
        };
        let mut entry = AuditEntry::new(
            &format!("private caller {task_id}"),
            &peer,
            task_id,
            &task,
            (outcome != Outcome::Refused).then_some(Access::ReadOnly),
            &result,
            SystemTime::now(),
        );
        entry.ts_ms = ts;
        entry.duration_ms = duration;
        entry.outcome = outcome;
        entry.origin = Some(format!("private origin of task {task_id}"));
        entry
    }

    fn observation(
        entry: &mut AuditEntry,
        model: &str,
        attempts: u32,
        passed: u32,
        total: u32,
        usage: Usage,
    ) {
        entry.model = Some(model.to_owned());
        entry.attempts = Some(attempts);
        entry.checks = Some(CheckTally { passed, total });
        entry.usage = Some(usage);
    }

    fn worker(name: &str, entries: Vec<AuditEntry>) -> WorkerAudit {
        WorkerAudit {
            worker: name.to_owned(),
            entries,
        }
    }

    async fn send_entries(
        owner: &Profile,
        now: u64,
        entries: Vec<AuditEntry>,
    ) -> Result<Option<Sent>> {
        export_with(
            owner,
            move || at(now),
            move |_| {
                Ok(BTreeMap::from([(
                    "fin".to_owned(),
                    vec![worker("stable", entries)],
                )]))
            },
        )
        .await
    }

    fn str_attribute(key: &str, value: &str) -> Value {
        json!({"key": key, "value": {"stringValue": value}})
    }

    fn int_attribute(key: &str, value: u64) -> Value {
        json!({"key": key, "value": {"intValue": value.to_string()}})
    }

    fn expected_release(version: &str) -> Vec<Value> {
        vec![
            str_attribute("proofkin.agent", "fin"),
            str_attribute("proofkin.agent.version", version),
        ]
    }

    fn expected_resource() -> Value {
        json!({"attributes": [
            str_attribute("service.name", "proofkin"),
            str_attribute("service.version", env!("CARGO_PKG_VERSION")),
            str_attribute("proofkin.owner", "alice"),
        ]})
    }

    fn expected_point(
        version: &str,
        start: Option<u64>,
        number: Value,
        labels: &[(&str, &str)],
    ) -> Value {
        let mut attrs = expected_release(version);
        attrs.extend(labels.iter().map(|(key, value)| str_attribute(key, value)));
        let key = if number.is_string() {
            "asInt"
        } else {
            "asDouble"
        };
        let mut point = json!({"attributes": attrs, "timeUnixNano": format!("{NOW_MS}000000")});
        point[key] = number;
        if let Some(start) = start {
            point["startTimeUnixNano"] = json!(format!("{start}000000"));
        }
        point
    }

    fn expected_metrics() -> (usize, Value) {
        let prev =
            |num, labels: &[(&str, &str)]| expected_point("1.1.0", Some(OLD_MS), num, labels);
        let next = |num, labels: &[(&str, &str)]| {
            expected_point("1.2.0", Some(RECENT_MS + 1_000), num, labels)
        };
        let daily = |version, val, labels: &[(&str, &str)]| {
            expected_point(version, None, json!(val), labels)
        };
        let outcome = |val: &'static str| [("proofkin.outcome", val)];
        let check = |val: &'static str| [("proofkin.check.result", val)];
        let quantile = |val: &'static str| [("proofkin.quantile", val)];
        let metrics = [
            (
                "attempts",
                "{attempt}",
                true,
                vec![next(json!("5"), &[]), prev(json!("3"), &[])],
            ),
            (
                "checks",
                "{check}",
                true,
                vec![
                    next(json!("2"), &check("passed")),
                    next(json!("1"), &check("failed")),
                    prev(json!("2"), &check("passed")),
                    prev(json!("2"), &check("failed")),
                ],
            ),
            (
                "checks.pass_rate",
                "1",
                false,
                vec![daily("1.2.0", 2.0 / 3.0, &[]), daily("1.1.0", 1.0, &[])],
            ),
            (
                "model.tasks",
                "{task}",
                true,
                vec![
                    next(json!("1"), &[("gen_ai.response.model", "model-b")]),
                    prev(json!("2"), &[("gen_ai.response.model", "model-a")]),
                ],
            ),
            (
                "task.duration",
                "s",
                false,
                vec![
                    daily("1.2.0", 30.0, &quantile("0.5")),
                    daily("1.2.0", 40.0, &quantile("0.95")),
                    daily("1.1.0", 10.0, &quantile("0.5")),
                    daily("1.1.0", 10.0, &quantile("0.95")),
                ],
            ),
            (
                "tasks",
                "{task}",
                true,
                vec![
                    next(json!("1"), &outcome("done")),
                    next(json!("1"), &outcome("failed")),
                    next(json!("1"), &outcome("cancelled")),
                    next(
                        json!("1"),
                        &[
                            ("proofkin.outcome", "refused"),
                            ("proofkin.refused_by", "budget"),
                        ],
                    ),
                    prev(json!("2"), &outcome("done")),
                    prev(json!("0"), &outcome("failed")),
                    prev(json!("0"), &outcome("cancelled")),
                ],
            ),
            (
                "usage.cached_input_tokens",
                "{token}",
                true,
                vec![prev(json!("30"), &[])],
            ),
            ("usage.cost_usd", "USD", true, vec![next(json!(0.25), &[])]),
            (
                "usage.input_tokens",
                "{token}",
                true,
                vec![next(json!("200"), &[]), prev(json!("100"), &[])],
            ),
            (
                "usage.output_tokens",
                "{token}",
                true,
                vec![next(json!("20"), &[]), prev(json!("10"), &[])],
            ),
            (
                "usage.premium_requests",
                "{request}",
                true,
                vec![prev(json!(2.0), &[])],
            ),
        ];
        let point_count = metrics.iter().map(|(_, _, _, points)| points.len()).sum();
        let metrics: Vec<Value> = metrics
            .into_iter()
            .map(|(name, unit, sum, points)| {
                let name = format!("proofkin.factory.{name}");
                if sum {
                    json!({"name": name, "unit": unit, "sum": {
                        "aggregationTemporality": 2, "isMonotonic": true, "dataPoints": points,
                    }})
                } else {
                    json!({"name": name, "unit": unit, "gauge": {"dataPoints": points}})
                }
            })
            .collect();
        (
            point_count,
            json!({"resourceMetrics": [{
                "resource": expected_resource(), "scopeMetrics": [{
                    "scope": {"name": "proofkin.factory"}, "metrics": metrics,
                }],
            }]}),
        )
    }

    fn expected_span(
        worker: &str,
        entry: &AuditEntry,
        outcome: &str,
        status: Value,
        extra: &[Value],
    ) -> Value {
        let key = format!(
            "{worker}|{}|{}|{}",
            entry.peer_id, entry.task_id, entry.ts_ms
        );
        let ids = data_encoding::HEXLOWER.encode(&Sha256::digest(key));
        let version = entry.agent.as_deref().unwrap().split_once('@').unwrap().1;
        let mut attrs = expected_release(version);
        attrs.extend([
            str_attribute("proofkin.worker", worker),
            str_attribute("proofkin.outcome", outcome),
            str_attribute("proofkin.provider", "copilot"),
            int_attribute(
                "proofkin.attempts",
                entry.attempts.unwrap_or_default().into(),
            ),
            int_attribute("proofkin.prompt.chars", PROMPT.chars().count() as u64),
        ]);
        attrs.extend_from_slice(extra);
        json!({
            "traceId": &ids[..32], "spanId": &ids[32..48],
            "name": "proofkin.factory.task", "kind": 1,
            "startTimeUnixNano": format!("{}000000", entry.ts_ms),
            "endTimeUnixNano": format!("{}000000", entry.ts_ms + entry.duration_ms),
            "attributes": attrs, "status": status,
        })
    }

    fn expected_done(
        worker: &str,
        entry: &AuditEntry,
        model: &str,
        checks: (u64, u64),
        usage: (u64, u64),
    ) -> Value {
        expected_span(
            worker,
            entry,
            "done",
            json!({"code": 1}),
            &[
                str_attribute("gen_ai.response.model", model),
                int_attribute("proofkin.checks.passed", checks.0),
                int_attribute("proofkin.checks.total", checks.1),
                int_attribute("gen_ai.usage.input_tokens", usage.0),
                int_attribute("gen_ai.usage.output_tokens", usage.1),
            ],
        )
    }

    fn spans(request: &Request) -> Vec<Value> {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        body["resourceSpans"][0]["scopeSpans"][0]["spans"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn reapplying_the_same_endpoint_keeps_its_header_and_interval() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let endpoint = format!("{HTTPS}collector.example/otlp/");
        configure(
            &owner,
            Some(&endpoint),
            Some(&format!("X-API-Key={TEST_KEY}")),
            Some("2m"),
        )
        .unwrap();

        for endpoint in [endpoint, format!("{HTTPS}COLLECTOR.example:443/otlp")] {
            let notice = configure(&owner, Some(&endpoint), None, None).unwrap();
            assert!(notice.is_none());
            let setting = load(&settings_path(&owner)).unwrap();
            assert_eq!(setting.every_secs, 120);
            assert_eq!(setting.header.as_deref(), Some("x-api-key"));
            assert_eq!(owner.telemetry_header().unwrap().as_deref(), Some(TEST_KEY));
        }
    }

    #[tokio::test]
    async fn changing_collector_deletes_its_old_header_and_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let (old_collector, old_endpoint) = collector().await;
        let (new_collector, new_endpoint) = collector().await;
        configure(
            &owner,
            Some(&old_endpoint),
            Some(&format!("X-API-Key={TEST_KEY}")),
            Some("2m"),
        )
        .unwrap();

        let notice = configure(&owner, Some(&new_endpoint), None, None).unwrap();
        assert_eq!(
            notice.as_deref(),
            Some(
                "the header x-api-key was for the old collector and is deleted; give --header again if the new one needs it"
            )
        );
        let setting = load(&settings_path(&owner)).unwrap();
        assert!(setting.header.is_none());
        assert!(owner.telemetry_header().unwrap().is_none());
        assert_eq!(setting.every_secs, 120);

        export_with(&owner, || at(NOW_MS), |_| Ok(BTreeMap::new()))
            .await
            .unwrap()
            .unwrap();
        assert!(old_collector.take_requests().is_empty());
        let requests = new_collector.take_requests();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].headers.contains_key("x-api-key"));
    }

    #[test]
    fn updates_only_the_given_settings_without_an_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let endpoint = format!("{HTTP}127.0.0.1:4318");
        configure(
            &owner,
            Some(&endpoint),
            Some(&format!("X-API-Key={TEST_KEY}")),
            None,
        )
        .unwrap();

        configure(&owner, None, None, Some("5m")).unwrap();
        let setting = load(&settings_path(&owner)).unwrap();
        assert_eq!(setting.endpoint.as_deref(), Some(endpoint.as_str()));
        assert_eq!(setting.every_secs, 300);
        assert_eq!(setting.header.as_deref(), Some("x-api-key"));
        assert_eq!(owner.telemetry_header().unwrap().as_deref(), Some(TEST_KEY));

        configure(&owner, None, Some("Authorization=rotated-test-value"), None).unwrap();
        let setting = load(&settings_path(&owner)).unwrap();
        assert_eq!(setting.endpoint.as_deref(), Some(endpoint.as_str()));
        assert_eq!(setting.every_secs, 300);
        assert_eq!(setting.header.as_deref(), Some("authorization"));
        assert_eq!(
            owner.telemetry_header().unwrap().as_deref(),
            Some("rotated-test-value")
        );
    }

    #[test]
    fn partial_updates_require_export_to_be_on() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        for (header, every) in [(None, Some("5m")), (Some("X-API-Key=test-value"), None)] {
            let error = configure(&owner, None, header, every).unwrap_err();
            assert_eq!(
                error.to_string(),
                "factory telemetry is off; turn the export on first with --endpoint URL"
            );
        }
        assert!(!settings_path(&owner).is_file());
        assert!(owner.telemetry_header().unwrap().is_none());
    }

    #[tokio::test]
    async fn exports_exact_otlp_metrics_and_text_free_spans_for_each_release() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let (collector, endpoint) = collector().await;
        configure(
            &owner,
            Some(&endpoint),
            Some(&format!("X-API-Key={TEST_KEY}")),
            None,
        )
        .unwrap();

        let mut old = entry("1.1.0", Outcome::Done, OLD_MS, 90_000, 1);
        observation(
            &mut old,
            "model-a",
            2,
            1,
            3,
            Usage {
                input_tokens: Some(90),
                cached_input_tokens: Some(30),
                output_tokens: Some(9),
                premium_requests: Some(1.5),
                ..Usage::default()
            },
        );
        let mut recent = entry("1.1.0", Outcome::Done, RECENT_MS, 10_000, 2);
        observation(
            &mut recent,
            "model-a",
            1,
            1,
            1,
            Usage {
                input_tokens: Some(10),
                output_tokens: Some(1),
                premium_requests: Some(0.5),
                ..Usage::default()
            },
        );
        let mut failed = entry("1.2.0", Outcome::Failed, RECENT_MS + 1_000, 40_000, 3);
        failed.attempts = Some(2);
        assert_eq!(failed.error.as_deref(), Some(ERROR));
        let mut done = entry("1.2.0", Outcome::Done, RECENT_MS + 2_000, 20_000, 4);
        observation(
            &mut done,
            "model-b",
            3,
            2,
            3,
            Usage {
                input_tokens: Some(200),
                output_tokens: Some(20),
                cost_usd: Some(0.25),
                ..Usage::default()
            },
        );
        let mut refused = entry("1.2.0", Outcome::Refused, RECENT_MS + 3_000, 0, 5);
        refused.refused_by = Some("budget".to_owned());
        let cancelled = entry("1.2.0", Outcome::Cancelled, RECENT_MS + 4_000, 30_000, 6);
        let mut unrelated = entry("1.2.0", Outcome::Done, RECENT_MS, 7_000, 7);
        unrelated.agent = Some("another-agent@1.2.0".to_owned());
        let expected_spans = vec![
            expected_done("stable", &old, "model-a", (1, 3), (90, 9)),
            expected_span(
                "canary",
                &refused,
                "refused",
                json!({"code": 2, "message": "refused by budget"}),
                &[str_attribute("proofkin.refused_by", "budget")],
            ),
            expected_done("stable", &recent, "model-a", (1, 1), (10, 1)),
            expected_done("canary", &done, "model-b", (2, 3), (200, 20)),
            expected_span("canary", &cancelled, "cancelled", json!({"code": 0}), &[]),
            expected_span(
                "canary",
                &failed,
                "failed",
                json!({"code": 2, "message": "failed"}),
                &[],
            ),
        ];
        let mut private = vec![
            PROMPT.to_owned(),
            OUTPUT.to_owned(),
            ERROR.to_owned(),
            FOLDER.to_owned(),
            TEST_KEY.to_owned(),
        ];
        for task in [&old, &recent, &done, &failed, &refused, &cancelled] {
            private.extend([
                task.origin.clone().unwrap(),
                task.peer.clone(),
                task.peer_id.clone(),
                task.prompt_sha256.clone(),
            ]);
        }
        let audits = BTreeMap::from([(
            "fin".to_owned(),
            vec![
                worker("stable", vec![recent, unrelated, old]),
                worker("canary", vec![failed, done, refused, cancelled]),
            ],
        )]);
        let sent = export_with(&owner, || at(NOW_MS), |_| Ok(audits))
            .await
            .unwrap()
            .unwrap();
        let requests = collector.take_requests();
        let [metrics, traces] = &requests[..] else {
            panic!("expected one request per signal")
        };
        assert_eq!(metrics.path, "/collector/v1/metrics");
        assert_eq!(traces.path, "/collector/v1/traces");
        let (points, expected) = expected_metrics();
        assert_eq!((sent.points, sent.spans), (points, expected_spans.len()));
        assert_eq!(
            serde_json::from_slice::<Value>(&metrics.body).unwrap(),
            expected
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&traces.body).unwrap(),
            json!({"resourceSpans": [{
                "resource": expected_resource(), "scopeSpans": [{
                    "scope": {"name": "proofkin.factory"}, "spans": expected_spans,
                }],
            }]})
        );
        for request in &requests {
            assert_eq!(request.method, Method::POST);
            assert_eq!(request.headers[CONTENT_TYPE], "application/json");
            assert_eq!(request.headers["x-api-key"], TEST_KEY);
            let text = std::str::from_utf8(&request.body).unwrap();
            for secret in &private {
                assert!(
                    !text.contains(secret),
                    "private task metadata in {}",
                    request.path
                );
            }
        }
        let saved = std::fs::read_to_string(settings_path(&owner)).unwrap();
        assert!(!saved.contains(TEST_KEY));
        assert_eq!(owner.telemetry_header().unwrap().as_deref(), Some(TEST_KEY));
        let setting = load(&settings_path(&owner)).unwrap();
        assert_eq!(setting.header.as_deref(), Some("x-api-key"));
        assert_eq!(setting.every_secs, 60);
        assert_eq!(setting.cursor.sent_through_ms, RECENT_MS + 41_000);
        let last = setting.last.unwrap();
        assert!(last.ok && last.reason.is_none());
        assert_eq!(last.at_ms, NOW_MS);
    }

    #[tokio::test]
    async fn sends_only_new_spans_and_waits_until_they_ended_ten_seconds_ago() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let (collector, endpoint) = collector().await;
        configure(&owner, Some(&endpoint), None, None).unwrap();
        let old = entry("1.1.0", Outcome::Done, RECENT_MS, 10_000, 1);
        let settling = entry("1.1.0", Outcome::Done, NOW_MS - 60_000, 50_001, 2);
        let arrived_late = entry("1.1.0", Outcome::Done, NOW_MS - 70_000, 50_000, 3);
        let mut audits = vec![old, settling];
        for (now, expected) in [
            (NOW_MS, Some(0)),
            (NOW_MS, None),
            (NOW_MS, Some(2)),
            (NOW_MS + 1, Some(1)),
        ] {
            if expected == Some(2) {
                audits.push(arrived_late.clone());
            }
            let sent = send_entries(&owner, now, audits.clone())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(sent.spans, usize::from(expected.is_some()));
            let requests = collector.take_requests();
            assert_eq!(requests.len(), 1 + sent.spans);
            if let Some(index) = expected {
                let expected =
                    expected_span("stable", &audits[index], "done", json!({"code": 1}), &[]);
                assert_eq!(spans(&requests[1]), vec![expected]);
            }
        }
    }

    #[tokio::test]
    async fn concurrent_exports_resume_after_a_thousand_spans_even_with_equal_end_times() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let (collector, endpoint) = collector().await;
        configure(&owner, Some(&endpoint), None, None).unwrap();
        let one = entry("1.1.0", Outcome::Done, RECENT_MS, 10_000, 0);
        let mut entries: Vec<_> = (0..1002)
            .map(|id| AuditEntry {
                task_id: id,
                ..one.clone()
            })
            .collect();
        entries[1001].duration_ms -= 1;
        let (first, second) = tokio::join!(
            send_entries(&owner, NOW_MS, entries.clone()),
            send_entries(&owner, NOW_MS, entries),
        );
        let mut counts = [
            first.unwrap().unwrap().spans,
            second.unwrap().unwrap().spans,
        ];
        counts.sort();
        assert_eq!(counts, [2, 1000]);
        let requests = collector.take_requests();
        let batches: Vec<_> = requests
            .iter()
            .filter(|request| request.path.ends_with("/v1/traces"))
            .map(spans)
            .collect();
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [1000, 2]);
        assert_eq!(
            batches[0][0]["endTimeUnixNano"],
            format!("{}000000", RECENT_MS + 9_999)
        );
        let unique: BTreeSet<_> = batches
            .iter()
            .flatten()
            .map(|span| span["spanId"].as_str().unwrap())
            .collect();
        assert_eq!(unique.len(), 1002);
        let setting = load(&settings_path(&owner)).unwrap();
        assert_eq!(setting.cursor.sent_through_ms, RECENT_MS + 10_000);
        assert!(setting.cursor.sent_through_span_id.is_none());
    }

    #[tokio::test]
    async fn failed_and_redirected_trace_requests_keep_the_cursor_and_record_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let (collector, endpoint) = collector().await;
        configure(
            &owner,
            Some(&endpoint),
            Some(&format!("Authorization={TEST_KEY}")),
            Some("10s"),
        )
        .unwrap();
        let old = entry("1.1.0", Outcome::Done, RECENT_MS, 1_000, 1);
        let new = entry("1.1.0", Outcome::Done, RECENT_MS, 2_000, 2);
        send_entries(&owner, NOW_MS, vec![old.clone()])
            .await
            .unwrap();
        collector.take_requests();
        let expected = expected_span("stable", &new, "done", json!({"code": 1}), &[]);
        for code in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::TEMPORARY_REDIRECT,
            StatusCode::NO_CONTENT,
        ] {
            collector.respond_to_traces_with(code);
            let result =
                send_entries(&owner, NOW_MS + 30_000, vec![old.clone(), new.clone()]).await;
            let requests = collector.take_requests();
            assert_eq!(
                requests
                    .iter()
                    .map(|req| req.path.as_str())
                    .collect::<Vec<_>>(),
                ["/collector/v1/metrics", "/collector/v1/traces"]
            );
            assert_eq!(spans(&requests[1]), vec![expected.clone()]);
            let settings = load(&settings_path(&owner)).unwrap();
            let last = settings.last.unwrap();
            assert_eq!(last.at_ms, NOW_MS + 30_000);
            assert_eq!(last.ok, code.is_success());
            if code.is_success() {
                assert_eq!(result.unwrap().unwrap().spans, 1);
                assert_eq!(settings.cursor.sent_through_ms, RECENT_MS + 2_000);
                assert!(last.reason.is_none());
            } else {
                let reason = format!("collector returned HTTP {} for traces", code.as_u16());
                let error = result.err().expect("collector did not accept traces");
                assert!(format!("{error:#}").contains(&reason));
                assert!(!format!("{error:#}").contains(TEST_KEY));
                assert_eq!(last.reason.as_deref(), Some(reason.as_str()));
                assert_eq!(settings.cursor.sent_through_ms, RECENT_MS + 1_000);
            }
        }
    }

    #[tokio::test]
    async fn never_configured_or_disabled_sends_nothing_and_disabling_forgets_the_header() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Profile::open_in(dir.path(), "alice").unwrap();
        let (collector, endpoint) = collector().await;
        assert!(
            export_with(&owner, || at(NOW_MS), |_| panic!("off: no audit reads"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(!settings_path(&owner).is_file());
        configure(
            &owner,
            Some(&endpoint),
            Some(&format!("X-API-Key={TEST_KEY}")),
            None,
        )
        .unwrap();
        disable(&owner).unwrap();
        assert!(owner.telemetry_header().unwrap().is_none());
        assert!(
            export_with(&owner, || at(NOW_MS), |_| panic!("off: no audit reads"))
                .await
                .unwrap()
                .is_none()
        );
        assert!(collector.take_requests().is_empty());
    }

    #[test]
    fn validates_collector_endpoints_headers_and_export_intervals() {
        for endpoint in [
            format!("{HTTPS}collector.example/otlp/"),
            format!("{HTTP}localhost:4318"),
            format!("{HTTP}127.0.0.1:4318"),
            format!("{HTTP}[::1]:4318"),
        ] {
            assert!(
                parse_endpoint(&endpoint).is_ok(),
                "valid endpoint: {endpoint}"
            );
        }
        for (endpoint, reason) in [
            (format!("{HTTP}collector.example:4318"), "HTTPS otherwise"),
            (format!("{HTTP}127.0.0.2:4318"), "HTTPS otherwise"),
            (format!("{HTTP}localhost.example"), "HTTPS otherwise"),
            (
                format!("{HTTPS}name:{TEST_KEY}@collector.example"),
                "user name or password",
            ),
            (
                format!("{HTTPS}@collector.example"),
                "user name or password",
            ),
            (
                format!("{HTTPS}collector.example:nonsense"),
                "valid HTTPS collector base URL",
            ),
            (
                format!("{HTTPS}collector.example/a b"),
                "valid HTTPS collector base URL",
            ),
            (
                format!("{HTTPS}collector.example/?key={TEST_KEY}"),
                "query or fragment",
            ),
            ("not a URL".to_owned(), "valid HTTPS collector base URL"),
        ] {
            let error = parse_endpoint(&endpoint).unwrap_err().to_string();
            assert!(
                error.contains(reason) && !error.contains(TEST_KEY),
                "{error}"
            );
        }
        let prefix = format!("{HTTPS}collector.example/");
        let longest = format!("{prefix}{}", "a".repeat(2048 - prefix.len()));
        assert!(parse_endpoint(&longest).is_ok());
        assert!(
            parse_endpoint(&(longest + "a"))
                .unwrap_err()
                .to_string()
                .contains("2,048")
        );

        let header = format!("Authorization=Bearer {TEST_KEY}");
        let (name, value) = parse_header(&header).unwrap();
        assert_eq!(name.as_str(), "authorization");
        assert_eq!(value, format!("Bearer {TEST_KEY}"));
        for header in [
            TEST_KEY.split_once('=').unwrap().0.to_owned(),
            format!("={TEST_KEY}"),
            format!("bad name={TEST_KEY}"),
            format!("X-Secret={TEST_KEY}\nmore"),
            format!("Content-Type={TEST_KEY}"),
            "X-Secret=".to_owned(),
        ] {
            let error = parse_header(&header).unwrap_err().to_string();
            assert!(
                error.contains("--header") && !error.contains(TEST_KEY),
                "{error}"
            );
        }
        for (text, secs) in [("10s", 10), ("60s", 60), ("5m", 300), ("1h", 3_600)] {
            assert_eq!(parse_every(text).unwrap(), secs);
        }
        for text in [
            "9s",
            "3601s",
            "2h",
            "tomorrow",
            "60",
            "18446744073709551615h",
        ] {
            assert!(
                parse_every(text)
                    .unwrap_err()
                    .to_string()
                    .contains("10s to 3600s")
            );
        }
    }
}
