//! Performance tests (#1039). A folder's `perf` check runs its load tests (k6, for an HTTP
//! service) or benchmarks (criterion, or the language's harness writing [`METRICS_FILE`]) alone
//! on the peer's machine: it takes every check slot, so no other work skews what it measures.
//! The worker keeps in its signed evidence each endpoint's latency (p50, p95, p99 and max),
//! throughput and error rate, the CPU and memory the service used, and compares them with a
//! baseline and the folder's SLOs: the check fails on an SLO missed or a regression beyond the
//! owner's margin.
//!
//! Each run's metrics are kept per folder and branch on the worker (in [`STORE_DIR`] of the
//! folder's worktrees). The baseline is the run of the commit the owner pins in
//! [`SLOS_FILE`], else the main branch's last run. A model's analysis ([`ANALYSIS_FILE`]),
//! proven by the built-in [`ANALYSIS`] check, names the slowest endpoint, the likely causes
//! in the code and fixes, each of which can become an issue ([`fix_issue`]).
//!
//! Metrics are whole numbers (nanoseconds, thousandths of a request a second, failures a
//! million) so the signed record reads back exactly.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::check_slots::CheckSlots;
use crate::evidence::{CheckOptions, CheckProgress, CheckResult};

/// The check's name: a folder check named so is run as performance tests.
pub const CHECK: &str = "perf";
/// The built-in check of a model's analysis of what the perf check measured.
pub const ANALYSIS: &str = "perf:analysis";
/// What a folder's bare `--check perf` runs.
pub const DEFAULT_COMMAND: &str = "k6 run perf/load.js";
/// The owner's SLOs, margin and pinned baseline, in the folder.
pub const SLOS_FILE: &str = "perf/slos.json";
/// The model's analysis, in the folder.
pub const ANALYSIS_FILE: &str = "perf/analysis.md";
/// Where a folder's runs are kept, by branch, in its worktrees folder.
pub const STORE_DIR: &str = ".perf";
/// The label of the issues filed from an analysis's fixes.
pub const LABEL: &str = "performance";
/// How far a run may be worse than its baseline, unless the owner says otherwise.
pub const DEFAULT_MARGIN: u32 = 10;
/// What a harness other than k6 and criterion writes, in [`ENV_DIR`].
pub const METRICS_FILE: &str = "metrics.json";
/// The folder of the worker's a run's harness writes its results to.
pub const ENV_DIR: &str = "PROOFKIN_PERF_DIR";
const K6_FILE: &str = "k6-summary.json";
const PROFILE_FILE: &str = "profile.txt";
const PID_FILE: &str = "service.pid";

const MAX_ENDPOINTS: usize = 100;
const MAX_NAME: usize = 200;
const MAX_SLOS: usize = 100;
const MAX_PROFILE: usize = 16 * 1024;
const MAX_KEPT: usize = 50;
const MAX_FILE: u64 = 16 << 20;
const MAX_FIXES: usize = 20;
const MAX_TEXT: usize = 2_000;
const MAX_REPORT_TEXT: usize = 6_000;
const SAMPLE_EVERY: Duration = Duration::from_millis(250);
/// Error rates may grow this much (in failures a million) over the margin before it's a
/// regression: 0.1 percentage points, so a handful of failures in a clean run aren't one.
const ERROR_SLACK_PPM: u64 = 1_000;

/// What a run measured, for an endpoint or the whole run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metrics {
    pub p50_ns: u64,
    pub p95_ns: u64,
    pub p99_ns: u64,
    pub max_ns: u64,
    /// Requests (or iterations) a second, in thousandths.
    pub throughput_milli: u64,
    pub requests: u64,
    /// Failed requests a million.
    pub errors_ppm: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Endpoint {
    pub name: String,
    pub metrics: Metrics,
}

/// The CPU (percent of one core) and memory the service, or the check, used.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub cpu_avg_percent: u32,
    pub cpu_peak_percent: u32,
    pub memory_avg_bytes: u64,
    pub memory_peak_bytes: u64,
    pub samples: u32,
    /// The service's own process (its harness wrote its ID), not the check's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub service: bool,
}

/// The run a run is compared with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Baseline {
    /// `pinned` (the owner's) or `main` (the main branch's last run).
    pub source: String,
    pub branch: String,
    pub commit: String,
    pub at: u64,
    pub total: Metrics,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<Endpoint>,
}

/// One of the owner's SLOs, in the units of [`Metrics`]; the whole run's without an endpoint.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p50_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p95_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p99_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errors_ppm: Option<u64>,
    /// The least throughput, in thousandths of a request a second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_throughput_milli: Option<u64>,
    /// Where it comes from (`design/operations.md SLO-2`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// An SLO missed, or a regression from the baseline beyond the margin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// `slo` or `regression`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// `p50`, `p95`, `p99`, `max`, `throughput`, `errors` or `metrics`.
    pub metric: String,
    pub value: u64,
    pub limit: u64,
    pub text: String,
}

/// A fix the analysis suggests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fix {
    /// `F1`, `F2`…
    pub id: String,
    pub title: String,
    pub cause: String,
    /// Where in the code (files and functions).
    pub place: String,
    pub fix: String,
}

/// A model's analysis of a run ([`ANALYSIS_FILE`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Analysis {
    /// Its `Slowest:` line: the endpoint, and what it says of it.
    pub slowest: String,
    pub summary: String,
    pub fixes: Vec<Fix>,
}

/// What one `perf` check measured, and how it compared.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerfReport {
    pub check: String,
    /// `k6`, `criterion` or what [`METRICS_FILE`] said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub at: u64,
    /// None when the check found no metrics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<Metrics>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<Endpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Baseline>,
    pub margin_percent: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slos: Vec<Slo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub findings: Vec<Finding>,
    /// The start of the profile the harness wrote, redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis: Option<Analysis>,
    /// What went wrong reading the results, the SLOs or the kept runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
    /// Said of the run without failing it (e.g. a pinned baseline with no run kept).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// A latency, in the unit that reads best.
pub fn duration_text(ns: u64) -> String {
    match ns {
        0..1_000 => format!("{ns} ns"),
        1_000..1_000_000 => format!("{:.1} µs", ns as f64 / 1e3),
        1_000_000..10_000_000_000 => format!("{:.1} ms", ns as f64 / 1e6),
        _ => format!("{:.1} s", ns as f64 / 1e9),
    }
}

fn rate_text(milli: u64) -> String {
    format!("{:.1}/s", milli as f64 / 1e3)
}

fn errors_text(ppm: u64) -> String {
    format!("{:.2}%", ppm as f64 / 1e4)
}

fn bytes_text(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

fn short(commit: &str) -> String {
    commit.chars().take(12).collect()
}

impl Metrics {
    fn line(&self) -> String {
        format!(
            "p50 {}, p95 {}, p99 {}, max {}; {}; errors {} ({} requests)",
            duration_text(self.p50_ns),
            duration_text(self.p95_ns),
            duration_text(self.p99_ns),
            duration_text(self.max_ns),
            rate_text(self.throughput_milli),
            errors_text(self.errors_ppm),
            self.requests
        )
    }

    /// As the web UI shows it: milliseconds, requests a second, a fraction.
    pub fn view(&self) -> Value {
        json!({
            "p50_ms": self.p50_ns as f64 / 1e6,
            "p95_ms": self.p95_ns as f64 / 1e6,
            "p99_ms": self.p99_ns as f64 / 1e6,
            "max_ms": self.max_ns as f64 / 1e6,
            "throughput": self.throughput_milli as f64 / 1e3,
            "requests": self.requests,
            "error_rate": self.errors_ppm as f64 / 1e6,
        })
    }
}

impl Slo {
    fn view(&self) -> Value {
        let ms = |ns: Option<u64>| ns.map(|ns| ns as f64 / 1e6);
        json!({
            "endpoint": self.endpoint,
            "p50_ms": ms(self.p50_ns),
            "p95_ms": ms(self.p95_ns),
            "p99_ms": ms(self.p99_ns),
            "max_ms": ms(self.max_ns),
            "error_rate": self.errors_ppm.map(|p| p as f64 / 1e6),
            "throughput": self.min_throughput_milli.map(|m| m as f64 / 1e3),
            "source": self.source,
        })
    }
}

impl PerfReport {
    /// The endpoint measured slowest: the highest p95, then p99, then the first by name.
    pub fn slowest(&self) -> Option<&Endpoint> {
        self.endpoints.iter().max_by(|a, b| {
            (a.metrics.p95_ns, a.metrics.p99_ns)
                .cmp(&(b.metrics.p95_ns, b.metrics.p99_ns))
                .then_with(|| b.name.cmp(&a.name))
        })
    }

    pub fn passed(&self) -> bool {
        self.total.is_some() && self.findings.is_empty() && self.errors.is_empty()
    }

    fn baseline_line(&self) -> Option<String> {
        let b = self.baseline.as_ref()?;
        let whose = match b.source.as_str() {
            "pinned" => "the owner's pinned baseline".to_owned(),
            _ => format!("the {} branch's last run", b.branch),
        };
        Some(format!(
            "Baseline: commit {} ({whose}); margin {}%",
            short(&b.commit),
            self.margin_percent
        ))
    }

    /// What the check found, as text: in its output, for the model and the person reading it.
    pub fn text(&self) -> String {
        let mut text = format!("Performance ({})", self.tool.as_deref().unwrap_or("perf"));
        if let (Some(branch), Some(commit)) = (&self.branch, &self.commit) {
            text += &format!(", branch {branch} at commit {}", short(commit));
        }
        text += ":\n";
        match &self.total {
            Some(total) => text += &format!("Total: {}\n", total.line()),
            None => text += "No metrics found.\n",
        }
        if let Some(slowest) = self.slowest() {
            text += &format!("Slowest endpoint: {}\n", slowest.name);
        }
        for e in &self.endpoints {
            text += &format!("- {}: {}\n", e.name, e.metrics.line());
        }
        if let Some(u) = &self.usage {
            text += &format!(
                "{}: CPU {}% average, {}% peak (of one core); memory {} average, {} peak\n",
                if u.service { "Service" } else { "Check" },
                u.cpu_avg_percent,
                u.cpu_peak_percent,
                bytes_text(u.memory_avg_bytes),
                bytes_text(u.memory_peak_bytes)
            );
        }
        match self.baseline_line() {
            Some(line) => text += &format!("{line}\n"),
            None => text += "Baseline: none yet (the main branch has no run kept)\n",
        }
        text += &format!("SLOs: {}\n", self.slos.len());
        for note in &self.notes {
            text += &format!("Note: {note}\n");
        }
        for f in &self.findings {
            text += &format!("FAILED: {}\n", f.text);
        }
        for e in &self.errors {
            text += &format!("PROBLEM: {e}\n");
        }
        clip(&text, MAX_REPORT_TEXT)
    }

    /// Its lines in a task's evidence summary.
    pub fn summary_markdown(&self) -> String {
        let mut text = format!(
            "**Performance** (`{}`, {}): ",
            self.check.replace('`', "'"),
            self.tool.as_deref().unwrap_or("perf")
        );
        match &self.total {
            Some(total) => text += &total.line(),
            None => text += "no metrics found",
        }
        if let Some(slowest) = self.slowest() {
            text += &format!(
                "; slowest `{}` (p95 {})",
                slowest.name.replace('`', "'"),
                duration_text(slowest.metrics.p95_ns)
            );
        }
        text += "\n";
        if let Some(line) = self.baseline_line() {
            text += &format!("- {line}\n");
        }
        for f in self.findings.iter().take(10) {
            text += &format!("- ❌ {}\n", f.text);
        }
        for e in self.errors.iter().take(5) {
            text += &format!("- ❌ {e}\n");
        }
        if let Some(a) = &self.analysis {
            text += &format!(
                "- Analysis: {} fix{} (slowest: {})\n",
                a.fixes.len(),
                if a.fixes.len() == 1 { "" } else { "es" },
                a.slowest
            );
        }
        text
    }

    /// As the web UI shows it: milliseconds, each endpoint with its baseline and SLO.
    pub fn view(&self) -> Value {
        let slo_for = |name: Option<&str>| {
            self.slos
                .iter()
                .find(|s| s.endpoint.as_deref() == name)
                .map(Slo::view)
        };
        let base_of = |name: &str| {
            self.baseline.as_ref().and_then(|b| {
                b.endpoints
                    .iter()
                    .find(|e| e.name == name)
                    .map(|e| e.metrics.view())
            })
        };
        let endpoints: Vec<Value> = self
            .endpoints
            .iter()
            .map(|e| {
                let mut v = e.metrics.view();
                v["name"] = json!(e.name);
                v["baseline"] = json!(base_of(&e.name));
                v["slo"] = json!(slo_for(Some(&e.name)));
                v
            })
            .collect();
        json!({
            "check": self.check,
            "tool": self.tool,
            "branch": self.branch,
            "commit": self.commit,
            "at": self.at,
            "passed": self.passed(),
            "total": self.total.as_ref().map(Metrics::view),
            "total_slo": slo_for(None),
            "endpoints": endpoints,
            "slowest": self.slowest().map(|e| e.name.clone()),
            "usage": self.usage,
            "baseline": self.baseline.as_ref().map(|b| json!({
                "source": b.source,
                "branch": b.branch,
                "commit": b.commit,
                "at": b.at,
                "total": b.total.view(),
            })),
            "margin_percent": self.margin_percent,
            "slos": self.slos.iter().map(Slo::view).collect::<Vec<_>>(),
            "findings": self.findings,
            "profile": self.profile,
            "analysis": self.analysis,
            "errors": self.errors,
            "notes": self.notes,
        })
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}…")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What a harness measured.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Measured {
    pub tool: String,
    pub total: Metrics,
    pub endpoints: Vec<Endpoint>,
}

fn ns_of_ms(ms: f64) -> u64 {
    if ms.is_finite() && ms > 0.0 {
        (ms * 1e6).round() as u64
    } else {
        0
    }
}

fn milli_of(rate: f64) -> u64 {
    if rate.is_finite() && rate > 0.0 {
        (rate * 1e3).round() as u64
    } else {
        0
    }
}

fn ppm_of(fraction: f64) -> u64 {
    if fraction.is_finite() && fraction > 0.0 {
        (fraction.min(1.0) * 1e6).round() as u64
    } else {
        0
    }
}

fn endpoint_name(name: &str) -> String {
    let name = crate::runs::one_line(name.trim());
    name.chars().take(MAX_NAME).collect()
}

/// k6's end-of-test summary, as `handleSummary` gets it (values under `values`) or as
/// `--summary-export` writes it (values in the metric). Each endpoint is a submetric tagged
/// `name` (or `endpoint`): `http_req_duration{name:GET /search}`.
pub fn parse_k6(text: &str) -> Result<Measured> {
    let summary: Value = serde_json::from_str(text).context("the k6 summary isn't JSON")?;
    let metrics = summary
        .get("metrics")
        .and_then(Value::as_object)
        .context("the k6 summary has no metrics")?;
    let stat = |metric: &Value, key: &str| -> Option<f64> {
        metric
            .get("values")
            .unwrap_or(metric)
            .get(key)
            .and_then(Value::as_f64)
    };
    let trend = |metric: &Value, into: &mut Metrics| {
        into.p50_ns = ns_of_ms(
            stat(metric, "p(50)")
                .or_else(|| stat(metric, "med"))
                .unwrap_or(0.0),
        );
        into.p95_ns = ns_of_ms(stat(metric, "p(95)").unwrap_or(0.0));
        into.p99_ns = ns_of_ms(stat(metric, "p(99)").unwrap_or(0.0));
        into.max_ns = ns_of_ms(stat(metric, "max").unwrap_or(0.0));
    };
    let counter = |metric: &Value, into: &mut Metrics| {
        into.requests = stat(metric, "count").unwrap_or(0.0).max(0.0).round() as u64;
        into.throughput_milli = milli_of(stat(metric, "rate").unwrap_or(0.0));
    };
    let failed = |metric: &Value, into: &mut Metrics| {
        into.errors_ppm = ppm_of(
            stat(metric, "rate")
                .or_else(|| stat(metric, "value"))
                .unwrap_or(0.0),
        );
    };
    let mut total = Metrics::default();
    let mut endpoints: BTreeMap<String, Metrics> = BTreeMap::new();
    let mut timed = false;
    for (key, metric) in metrics {
        let (base, tag) = match key.split_once('{') {
            None => (key.as_str(), None),
            Some((base, tags)) => {
                let tags = tags.strip_suffix('}').unwrap_or(tags);
                match tags.split_once(':') {
                    Some(("name" | "endpoint", value)) => (base, Some(endpoint_name(value))),
                    _ => continue,
                }
            }
        };
        let into = match &tag {
            None => &mut total,
            Some(name) => {
                if !endpoints.contains_key(name) && endpoints.len() >= MAX_ENDPOINTS {
                    continue;
                }
                endpoints.entry(name.clone()).or_default()
            }
        };
        match base {
            "http_req_duration" => {
                trend(metric, into);
                timed |= tag.is_none();
            }
            "http_reqs" => counter(metric, into),
            "http_req_failed" => failed(metric, into),
            _ => {}
        }
    }
    // A test of something other than HTTP: its iterations.
    if !timed {
        let iteration = metrics
            .get("iteration_duration")
            .context("the k6 summary has neither http_req_duration nor iteration_duration")?;
        trend(iteration, &mut total);
        if let Some(iterations) = metrics.get("iterations") {
            counter(iterations, &mut total);
        }
    }
    Ok(Measured {
        tool: "k6".into(),
        total,
        endpoints: endpoints
            .into_iter()
            .map(|(name, metrics)| Endpoint { name, metrics })
            .collect(),
    })
}

/// The nearest-rank percentile `p` of `sorted`.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Latency percentiles and throughput of per-iteration times in nanoseconds.
fn of_samples(per_iter: &mut [f64], iterations: u64) -> Metrics {
    per_iter.sort_by(f64::total_cmp);
    let mean = per_iter.iter().sum::<f64>() / per_iter.len().max(1) as f64;
    let ns = |v: f64| v.max(0.0).round() as u64;
    Metrics {
        p50_ns: ns(percentile(per_iter, 50.0)),
        p95_ns: ns(percentile(per_iter, 95.0)),
        p99_ns: ns(percentile(per_iter, 99.0)),
        max_ns: ns(per_iter.last().copied().unwrap_or(0.0)),
        throughput_milli: if mean > 0.0 {
            (1e12 / mean).round() as u64
        } else {
            0
        },
        requests: iterations,
        errors_ppm: 0,
    }
}

/// Criterion's results under `dir` (its `CRITERION_HOME`): each benchmark's
/// `new/benchmark.json` and `new/sample.json`, an endpoint per benchmark; none if there are
/// none.
pub fn parse_criterion(dir: &Path) -> Result<Option<Measured>> {
    let mut found = Vec::new();
    find_criterion(dir, 0, &mut found);
    found.sort();
    let mut endpoints = Vec::new();
    let mut pooled = Vec::new();
    let mut iterations = 0;
    for new in found.into_iter().take(MAX_ENDPOINTS) {
        let benchmark: Value = serde_json::from_str(&read_small(&new.join("benchmark.json"))?)
            .with_context(|| format!("{} isn't JSON", new.join("benchmark.json").display()))?;
        let sample: Value = serde_json::from_str(&read_small(&new.join("sample.json"))?)
            .with_context(|| format!("{} isn't JSON", new.join("sample.json").display()))?;
        let name = benchmark["full_id"]
            .as_str()
            .or_else(|| benchmark["title"].as_str())
            .context("a criterion benchmark has no full_id")?;
        let numbers = |key: &str| -> Vec<f64> {
            sample[key]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
                .unwrap_or_default()
        };
        let (iters, times) = (numbers("iters"), numbers("times"));
        let mut per_iter: Vec<f64> = iters
            .iter()
            .zip(&times)
            .filter(|(i, _)| **i > 0.0)
            .map(|(i, t)| t / i)
            .collect();
        if per_iter.is_empty() {
            continue;
        }
        let count = iters.iter().sum::<f64>().round() as u64;
        iterations += count;
        pooled.extend_from_slice(&per_iter);
        endpoints.push(Endpoint {
            name: endpoint_name(name),
            metrics: of_samples(&mut per_iter, count),
        });
    }
    if endpoints.is_empty() {
        return Ok(None);
    }
    Ok(Some(Measured {
        tool: "criterion".into(),
        total: of_samples(&mut pooled, iterations),
        endpoints,
    }))
}

fn find_criterion(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if entry.file_name() == "new" && path.join("sample.json").is_file() {
            found.push(path);
        } else if entry.file_name() != "report" {
            find_criterion(&path, depth + 1, found);
        }
    }
}

/// [`METRICS_FILE`]: what another harness measured, in milliseconds, requests a second and
/// fractions. Without a total, the endpoints' worst latencies, summed throughput and
/// request-weighted error rate stand for it.
pub fn parse_metrics(text: &str) -> Result<Measured> {
    #[derive(Deserialize, Default)]
    struct Plain {
        #[serde(default)]
        p50_ms: f64,
        #[serde(default)]
        p95_ms: f64,
        #[serde(default)]
        p99_ms: f64,
        #[serde(default)]
        max_ms: f64,
        #[serde(default)]
        throughput: f64,
        #[serde(default)]
        requests: f64,
        #[serde(default)]
        error_rate: f64,
    }
    #[derive(Deserialize)]
    struct Named {
        name: String,
        #[serde(flatten)]
        metrics: Plain,
    }
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        tool: Option<String>,
        #[serde(default)]
        total: Option<Plain>,
        #[serde(default)]
        endpoints: Vec<Named>,
    }
    let file: File = serde_json::from_str(text)
        .with_context(|| format!("{METRICS_FILE} isn't a list of endpoints' metrics"))?;
    let metrics = |p: &Plain| Metrics {
        p50_ns: ns_of_ms(p.p50_ms),
        p95_ns: ns_of_ms(p.p95_ms),
        p99_ns: ns_of_ms(p.p99_ms),
        max_ns: ns_of_ms(p.max_ms),
        throughput_milli: milli_of(p.throughput),
        requests: p.requests.max(0.0).round() as u64,
        errors_ppm: ppm_of(p.error_rate),
    };
    let endpoints: Vec<Endpoint> = file
        .endpoints
        .iter()
        .take(MAX_ENDPOINTS)
        .map(|e| Endpoint {
            name: endpoint_name(&e.name),
            metrics: metrics(&e.metrics),
        })
        .collect();
    let total = match &file.total {
        Some(total) => metrics(total),
        None if endpoints.is_empty() => bail!("{METRICS_FILE} has no total and no endpoints"),
        None => {
            let all = endpoints.iter().map(|e| &e.metrics);
            let requests: u64 = all.clone().map(|m| m.requests).sum();
            let failed: u128 = all
                .clone()
                .map(|m| u128::from(m.errors_ppm) * u128::from(m.requests))
                .sum();
            Metrics {
                p50_ns: all.clone().map(|m| m.p50_ns).max().unwrap_or(0),
                p95_ns: all.clone().map(|m| m.p95_ns).max().unwrap_or(0),
                p99_ns: all.clone().map(|m| m.p99_ns).max().unwrap_or(0),
                max_ns: all.clone().map(|m| m.max_ns).max().unwrap_or(0),
                throughput_milli: all.clone().map(|m| m.throughput_milli).sum(),
                requests,
                errors_ppm: failed
                    .checked_div(u128::from(requests))
                    .map_or(0, |p| p as u64),
            }
        }
    };
    Ok(Measured {
        tool: file
            .tool
            .map(|t| endpoint_name(&t))
            .unwrap_or_else(|| "metrics.json".into()),
        total,
        endpoints,
    })
}

fn read_small(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        bail!("{} isn't a file of at most 16 MB", path.display());
    }
    std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

/// What the run's harness wrote to `scratch`: [`METRICS_FILE`], k6's summary or criterion's
/// results, in that order; none if none.
fn read_measured(scratch: &Path) -> Result<Option<Measured>> {
    let metrics = scratch.join(METRICS_FILE);
    if metrics.exists() {
        return parse_metrics(&read_small(&metrics)?).map(Some);
    }
    let k6 = scratch.join(K6_FILE);
    if k6.exists() {
        return parse_k6(&read_small(&k6)?).map(Some);
    }
    parse_criterion(&scratch.join("criterion"))
}

/// The owner's SLOs, margin and pinned baseline ([`SLOS_FILE`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub slos: Vec<Slo>,
    pub margin_percent: u32,
    /// A commit (or its start) whose run is the baseline.
    pub baseline: Option<String>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            slos: Vec::new(),
            margin_percent: DEFAULT_MARGIN,
            baseline: None,
        }
    }
}

/// Reads [`SLOS_FILE`] in `dir`: the default policy if there is none.
pub fn load_policy(dir: &Path) -> Result<Policy> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SloSpec {
        #[serde(default)]
        endpoint: Option<String>,
        #[serde(default)]
        p50_ms: Option<f64>,
        #[serde(default)]
        p95_ms: Option<f64>,
        #[serde(default)]
        p99_ms: Option<f64>,
        #[serde(default)]
        max_ms: Option<f64>,
        #[serde(default)]
        error_rate: Option<f64>,
        #[serde(default)]
        throughput: Option<f64>,
        #[serde(default)]
        source: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct File {
        #[serde(default)]
        slos: Vec<SloSpec>,
        #[serde(default)]
        margin_percent: Option<u32>,
        #[serde(default)]
        baseline: Option<String>,
    }
    let path = dir.join(SLOS_FILE);
    if !path.exists() {
        return Ok(Policy::default());
    }
    let file: File = serde_json::from_str(&read_small(&path)?)
        .with_context(|| format!("{SLOS_FILE} isn't valid"))?;
    if file.slos.len() > MAX_SLOS {
        bail!("{SLOS_FILE} has more than {MAX_SLOS} SLOs");
    }
    let margin_percent = file.margin_percent.unwrap_or(DEFAULT_MARGIN);
    if margin_percent > 1_000 {
        bail!("{SLOS_FILE}: margin_percent must be at most 1000");
    }
    let baseline = match file.baseline.map(|b| b.trim().to_ascii_lowercase()) {
        Some(b) if (4..=40).contains(&b.len()) && b.chars().all(|c| c.is_ascii_hexdigit()) => {
            Some(b)
        }
        Some(b) => bail!("{SLOS_FILE}: baseline must be a commit, got {b:?}"),
        None => None,
    };
    let limit = |v: Option<f64>, what: &str| -> Result<Option<f64>> {
        match v {
            Some(v) if !v.is_finite() || v < 0.0 => bail!("{SLOS_FILE}: {what} must be positive"),
            v => Ok(v),
        }
    };
    let mut slos = Vec::new();
    for spec in file.slos {
        let ms = |v, what| limit(v, what).map(|v| v.map(ns_of_ms));
        let slo = Slo {
            endpoint: spec.endpoint.as_deref().map(endpoint_name),
            p50_ns: ms(spec.p50_ms, "p50_ms")?,
            p95_ns: ms(spec.p95_ms, "p95_ms")?,
            p99_ns: ms(spec.p99_ms, "p99_ms")?,
            max_ns: ms(spec.max_ms, "max_ms")?,
            errors_ppm: limit(spec.error_rate, "error_rate")?.map(ppm_of),
            min_throughput_milli: limit(spec.throughput, "throughput")?.map(milli_of),
            source: spec
                .source
                .map(|s| clip(&crate::runs::one_line(&s), MAX_NAME)),
        };
        slos.push(slo);
    }
    Ok(Policy {
        slos,
        margin_percent,
        baseline,
    })
}

fn over(value: u64, base: u64, margin: u32) -> bool {
    u128::from(value) * 100 > u128::from(base) * (100 + u128::from(margin))
}

fn change_text(value: u64, base: u64) -> String {
    if base == 0 {
        return "from nothing".into();
    }
    let percent = (value as f64 - base as f64) / base as f64 * 100.0;
    format!("{percent:+.0}%")
}

/// What misses: each SLO the run misses, and each latency, throughput and error rate that
/// regressed from `baseline` beyond `policy`'s margin (max, CPU and memory are shown, never
/// failed on: a single slow request or a busy machine isn't a regression).
pub fn compare(
    total: &Metrics,
    endpoints: &[Endpoint],
    baseline: Option<&Baseline>,
    policy: &Policy,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let margin = policy.margin_percent;
    let label = |endpoint: Option<&str>| match endpoint {
        Some(name) => name.to_owned(),
        None => "the whole run".to_owned(),
    };
    if let Some(base) = baseline {
        let mut pairs: Vec<(Option<&str>, &Metrics, &Metrics)> = vec![(None, total, &base.total)];
        for e in endpoints {
            if let Some(b) = base.endpoints.iter().find(|b| b.name == e.name) {
                pairs.push((Some(&e.name), &e.metrics, &b.metrics));
            }
        }
        for (endpoint, now, was) in pairs {
            let who = label(endpoint);
            let mut regressed = |metric: &str, value: u64, limit: u64, text: String| {
                findings.push(Finding {
                    kind: "regression".into(),
                    endpoint: endpoint.map(str::to_owned),
                    metric: metric.into(),
                    value,
                    limit,
                    text,
                });
            };
            for (metric, value, base) in [
                ("p50", now.p50_ns, was.p50_ns),
                ("p95", now.p95_ns, was.p95_ns),
                ("p99", now.p99_ns, was.p99_ns),
            ] {
                if over(value, base, margin) {
                    regressed(
                        metric,
                        value,
                        base,
                        format!(
                            "{who} {metric} {} regressed {} from the baseline's {} (margin {margin}%)",
                            duration_text(value),
                            change_text(value, base),
                            duration_text(base)
                        ),
                    );
                }
            }
            let floor = u128::from(was.throughput_milli) * u128::from(100 - margin.min(100));
            if u128::from(now.throughput_milli) * 100 < floor {
                regressed(
                    "throughput",
                    now.throughput_milli,
                    was.throughput_milli,
                    format!(
                        "{who} throughput {} fell {} from the baseline's {} (margin {margin}%)",
                        rate_text(now.throughput_milli),
                        change_text(now.throughput_milli, was.throughput_milli),
                        rate_text(was.throughput_milli)
                    ),
                );
            }
            let allowed = u128::from(was.errors_ppm) * (100 + u128::from(margin)) / 100
                + u128::from(ERROR_SLACK_PPM);
            if u128::from(now.errors_ppm) > allowed {
                regressed(
                    "errors",
                    now.errors_ppm,
                    was.errors_ppm,
                    format!(
                        "{who} error rate {} rose from the baseline's {} (margin {margin}%)",
                        errors_text(now.errors_ppm),
                        errors_text(was.errors_ppm)
                    ),
                );
            }
        }
    }
    for slo in &policy.slos {
        let source = slo
            .source
            .as_deref()
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        let metrics = match &slo.endpoint {
            None => total,
            Some(name) => match endpoints.iter().find(|e| &e.name == name) {
                Some(e) => &e.metrics,
                None => {
                    findings.push(Finding {
                        kind: "slo".into(),
                        endpoint: Some(name.clone()),
                        metric: "metrics".into(),
                        value: 0,
                        limit: 0,
                        text: format!(
                            "{name} has an SLO{source} but the run measured no endpoint of that name"
                        ),
                    });
                    continue;
                }
            },
        };
        let who = label(slo.endpoint.as_deref());
        let mut missed = |metric: &str, value: u64, limit: u64, text: String| {
            findings.push(Finding {
                kind: "slo".into(),
                endpoint: slo.endpoint.clone(),
                metric: metric.into(),
                value,
                limit,
                text,
            });
        };
        for (metric, value, limit) in [
            ("p50", metrics.p50_ns, slo.p50_ns),
            ("p95", metrics.p95_ns, slo.p95_ns),
            ("p99", metrics.p99_ns, slo.p99_ns),
            ("max", metrics.max_ns, slo.max_ns),
        ] {
            if let Some(limit) = limit
                && value > limit
            {
                missed(
                    metric,
                    value,
                    limit,
                    format!(
                        "{who} {metric} {} is over its SLO of {}{source}",
                        duration_text(value),
                        duration_text(limit)
                    ),
                );
            }
        }
        if let Some(limit) = slo.errors_ppm
            && metrics.errors_ppm > limit
        {
            missed(
                "errors",
                metrics.errors_ppm,
                limit,
                format!(
                    "{who} error rate {} is over its SLO of {}{source}",
                    errors_text(metrics.errors_ppm),
                    errors_text(limit)
                ),
            );
        }
        if let Some(limit) = slo.min_throughput_milli
            && metrics.throughput_milli < limit
        {
            missed(
                "throughput",
                metrics.throughput_milli,
                limit,
                format!(
                    "{who} throughput {} is under its SLO of {}{source}",
                    rate_text(metrics.throughput_milli),
                    rate_text(limit)
                ),
            );
        }
    }
    findings
}

/// A run kept for a branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    branch: String,
    commit: String,
    at: u64,
    total: Metrics,
    #[serde(default)]
    endpoints: Vec<Endpoint>,
    #[serde(default)]
    usage: Option<Usage>,
    /// It missed an SLO or regressed: kept, but never a baseline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    failed: bool,
}

/// Where a perf check's run is kept and compared: the folder's store on the worker, the
/// branch and commit it ran on, and the folder whose [`SLOS_FILE`] is the owner's.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    pub store: PathBuf,
    pub branch: String,
    pub commit: String,
    /// The owner's folder as it is: a step's model can't loosen its SLOs.
    pub owner_dir: Option<PathBuf>,
}

impl Place {
    /// The place of a run in `dir`, on `branch` if given, else the branch `dir` is on; none
    /// if `dir` isn't in a Git repository with a commit.
    pub(crate) async fn of(
        store: PathBuf,
        owner_dir: Option<&Path>,
        dir: &Path,
        branch: Option<&str>,
    ) -> Option<Self> {
        let (head, commit) = crate::worktree::Worktree::head_of(dir).await.ok()?;
        Some(Self {
            store,
            branch: branch.map(str::to_owned).unwrap_or(head),
            commit,
            owner_dir: owner_dir.map(Path::to_path_buf),
        })
    }
}

fn branch_file(store: &Path, branch: &str) -> PathBuf {
    let hash = crate::evidence::sha256_hex(branch.as_bytes());
    store.join(format!("branch-{}.json", &hash[..16]))
}

fn load_kept(path: &Path) -> Vec<Kept> {
    read_small(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// The run `place`'s run is compared with: the owner's pinned commit's latest run on any
/// branch, else the main (or master) branch's last run; never a run that failed. A note says
/// when a pinned commit has no run kept.
fn find_baseline(place: &Place, pinned: Option<&str>, notes: &mut Vec<String>) -> Option<Baseline> {
    let baseline = |source: &str, kept: Kept| Baseline {
        source: source.into(),
        branch: kept.branch,
        commit: kept.commit,
        at: kept.at,
        total: kept.total,
        endpoints: kept.endpoints,
    };
    if let Some(pinned) = pinned {
        let mut runs: Vec<Kept> = std::fs::read_dir(&place.store)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("branch-"))
            .flat_map(|e| load_kept(&e.path()))
            .filter(|k| !k.failed && k.commit.starts_with(pinned))
            .collect();
        runs.sort_by_key(|k| k.at);
        match runs.pop() {
            Some(kept) => return Some(baseline("pinned", kept)),
            None => notes.push(format!(
                "the pinned baseline {pinned} has no run kept; compared with the main branch's last run"
            )),
        }
    }
    ["main", "master"].into_iter().find_map(|branch| {
        load_kept(&branch_file(&place.store, branch))
            .into_iter()
            .rev()
            .find(|kept| !kept.failed)
            .map(|kept| baseline("main", kept))
    })
}

/// Keeps `kept` with its branch's runs (the latest [`MAX_KEPT`]).
fn record(store: &Path, kept: Kept) -> Result<()> {
    std::fs::create_dir_all(store).with_context(|| format!("creating {}", store.display()))?;
    let path = branch_file(store, &kept.branch);
    let _lock = crate::store::FileLock::acquire(&path)?;
    let mut runs = load_kept(&path);
    runs.push(kept);
    if runs.len() > MAX_KEPT {
        runs.drain(..runs.len() - MAX_KEPT);
    }
    crate::store::write_atomic(&path, &serde_json::to_vec_pretty(&runs)?)
}

/// What the check runs with: the folder for its results, k6's summary there with the
/// percentiles Proofkin reads, and criterion's results there.
fn environment(scratch: &Path) -> Vec<(String, String)> {
    let dir = scratch.to_string_lossy().into_owned();
    vec![
        (ENV_DIR.into(), dir.clone()),
        (
            "K6_SUMMARY_TREND_STATS".into(),
            "avg,min,med,max,p(50),p(90),p(95),p(99)".into(),
        ),
        (
            "K6_SUMMARY_EXPORT".into(),
            scratch.join(K6_FILE).to_string_lossy().into_owned(),
        ),
        (
            "CRITERION_HOME".into(),
            scratch.join("criterion").to_string_lossy().into_owned(),
        ),
        ("K6_NO_USAGE_REPORT".into(), "true".into()),
        ("CI".into(), "1".into()),
    ]
}

/// Samples the CPU and memory of the check's process tree (or the service's, once its
/// harness writes its ID) until stopped.
struct Sampler {
    stop: Arc<AtomicBool>,
    handle: tokio::task::JoinHandle<Option<Usage>>,
}

impl Sampler {
    fn start(pid: Arc<AtomicU32>, pid_file: PathBuf) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = tokio::task::spawn_blocking(move || sample(&pid, &pid_file, &flag));
        Self { stop, handle }
    }

    async fn finish(self) -> Option<Usage> {
        self.stop.store(true, Ordering::SeqCst);
        self.handle.await.ok().flatten()
    }
}

fn sample(pid: &AtomicU32, pid_file: &Path, stop: &AtomicBool) -> Option<Usage> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new().ok()?;
    let (mut cpu, mut memory) = (Vec::<f32>::new(), Vec::<u64>::new());
    let mut measured_root = None;
    let mut service = false;
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(SAMPLE_EVERY);
        let named = std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|p| *p != 0);
        let root = named.unwrap_or_else(|| pid.load(Ordering::SeqCst));
        if root == 0 {
            continue;
        }
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_cpu()
                .with_memory(),
        );
        let root = Pid::from_u32(root);
        if system.process(root).is_none() {
            continue;
        }
        let mut children = HashMap::<Pid, Vec<Pid>>::new();
        for process in system.processes().values() {
            if let Some(parent) = crate::evidence::live_parent(&system, process) {
                children
                    .entry(parent.pid())
                    .or_default()
                    .push(process.pid());
            }
        }
        let (mut used_cpu, mut used_memory) = (0f32, 0u64);
        let mut pending = vec![root];
        let mut seen = std::collections::HashSet::new();
        while let Some(pid) = pending.pop() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(process) = system.process(pid) {
                used_cpu += process.cpu_usage();
                used_memory += process.memory();
            }
            pending.extend(children.remove(&pid).into_iter().flatten());
        }
        // A process's CPU use is measured between two looks at it.
        if measured_root == Some(root) {
            cpu.push(used_cpu);
        }
        measured_root = Some(root);
        service = named.is_some();
        memory.push(used_memory);
    }
    if memory.is_empty() {
        return None;
    }
    let percent = |v: f32| v.max(0.0).round() as u32;
    Some(Usage {
        cpu_avg_percent: percent(cpu.iter().sum::<f32>() / cpu.len().max(1) as f32),
        cpu_peak_percent: percent(cpu.iter().copied().fold(0.0, f32::max)),
        memory_avg_bytes: memory.iter().sum::<u64>() / memory.len() as u64,
        memory_peak_bytes: memory.iter().copied().max().unwrap_or(0),
        samples: memory.len() as u32,
        service,
    })
}

/// Runs check `name` (`command`) in `dir` as a perf check: alone on the machine (it takes
/// every slot of `slots`), its CPU and memory sampled, its harness's results read from a
/// folder of the worker's, and compared with the baseline and the owner's SLOs. At `place`,
/// the run is kept for its branch; without one (a model's own run) nothing is kept. It
/// passes when the command does, metrics were found and nothing missed.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run(
    slots: Result<&CheckSlots, &anyhow::Error>,
    name: &str,
    command: &str,
    dir: &Path,
    timeout: Duration,
    live: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    place: Option<&Place>,
    progress: impl FnMut(CheckProgress),
) -> (CheckResult, PerfReport) {
    let mut report = PerfReport {
        check: name.to_owned(),
        branch: place.map(|p| p.branch.clone()),
        commit: place.map(|p| p.commit.clone()),
        at: now_unix(),
        margin_percent: DEFAULT_MARGIN,
        ..Default::default()
    };
    let scratch =
        std::env::temp_dir().join(format!("proofkin-perf-{}", uuid::Uuid::new_v4().simple()));
    if let Err(e) = std::fs::create_dir_all(&scratch) {
        report
            .errors
            .push(format!("couldn't make a folder for the results: {e}"));
    }
    let pid = Arc::new(AtomicU32::new(0));
    let options = CheckOptions {
        env: environment(&scratch),
        live,
        exclusive: true,
        pid: Some(pid.clone()),
        ..Default::default()
    };
    let sampler = Sampler::start(pid, scratch.join(PID_FILE));
    let (mut result, _) =
        crate::evidence::run_check_options(slots, name, command, dir, timeout, &options, progress)
            .await;
    report.usage = sampler.finish().await;
    match read_measured(&scratch) {
        Ok(Some(measured)) => {
            report.tool = Some(measured.tool);
            report.total = Some(measured.total);
            report.endpoints = measured.endpoints;
        }
        Ok(None) => report.errors.push(format!(
            "the check wrote no results: k6's summary, criterion's or {METRICS_FILE} in ${ENV_DIR}"
        )),
        Err(e) => report
            .errors
            .push(crate::redact::redact(&format!("{e:#}")).0),
    }
    if let Ok(profile) = read_small(&scratch.join(PROFILE_FILE)) {
        report.profile = Some(clip(&crate::redact::redact(&profile).0, MAX_PROFILE));
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let policy_dir = place
        .and_then(|p| p.owner_dir.as_deref())
        .filter(|d| d.join(SLOS_FILE).exists())
        .unwrap_or(dir);
    let policy = match load_policy(policy_dir) {
        Ok(policy) => policy,
        Err(e) => {
            report.errors.push(format!("{e:#}"));
            Policy::default()
        }
    };
    report.margin_percent = policy.margin_percent;
    report.slos = policy.slos.clone();
    if let Some(place) = place {
        report.baseline = find_baseline(place, policy.baseline.as_deref(), &mut report.notes);
    }
    if let Some(total) = &report.total {
        report.findings = compare(total, &report.endpoints, report.baseline.as_ref(), &policy);
        // A run whose command failed may have measured only part of the load.
        if let Some(place) = place
            && result.passed
        {
            let kept = Kept {
                branch: place.branch.clone(),
                commit: place.commit.clone(),
                at: report.at,
                total: total.clone(),
                endpoints: report.endpoints.clone(),
                usage: report.usage.clone(),
                failed: !report.findings.is_empty() || !report.errors.is_empty(),
            };
            if let Err(e) = record(&place.store, kept) {
                report
                    .notes
                    .push(format!("the run couldn't be kept: {e:#}"));
            }
        }
    }
    result.passed = result.passed && report.passed();
    result.output = format!("{}\n\n{}", report.text(), result.output.trim_end());
    (result, report)
}

/// Reads [`ANALYSIS_FILE`]:
///
/// ```markdown
/// # Performance analysis
/// Slowest: GET /search (p95 420 ms)
/// What is slow and what the numbers show.
///
/// ## F1: Cache the search index
/// Cause: ...
/// Where: src/search.rs
/// Fix: ...
/// ```
pub fn parse_analysis(text: &str) -> Result<Analysis> {
    let plain = |line: &str| line.replace(['*', '`'], "").trim().to_owned();
    let mut slowest = None;
    let mut summary = Vec::new();
    let mut fixes: Vec<Fix> = Vec::new();
    // The field of the current fix that a line goes on with.
    let mut field: Option<&str> = None;
    for raw in text.lines() {
        let line = plain(raw);
        if let Some(heading) = line.strip_prefix("## ") {
            let heading = heading.trim();
            let (id, title) = heading
                .split_once([':', ' ', '.'])
                .map(|(id, title)| (id.trim(), title.trim_start_matches([':', '-', '.', ' '])))
                .unwrap_or((heading, ""));
            if id.len() >= 2
                && id.starts_with(['F', 'f'])
                && id[1..].chars().all(|c| c.is_ascii_digit())
            {
                fixes.push(Fix {
                    id: id.to_uppercase(),
                    title: clip(title.trim(), MAX_NAME),
                    ..Default::default()
                });
                field = None;
            } else {
                // Another section: what follows belongs to no fix.
                field = Some("none");
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if slowest.is_none()
            && let Some(rest) = strip_key(&line, "slowest")
        {
            slowest = Some(clip(rest, 300));
            continue;
        }
        let in_fix = !fixes.is_empty() && field != Some("none");
        if !in_fix {
            if slowest.is_some() && fixes.is_empty() && field.is_none() && !line.is_empty() {
                summary.push(line);
            }
            continue;
        }
        let Some(fix) = fixes.last_mut() else {
            continue;
        };
        let (key, rest) = match ["cause", "where", "fix"]
            .into_iter()
            .find_map(|key| strip_key(&line, key).map(|rest| (key, rest)))
        {
            Some((key, rest)) => (key, rest.to_owned()),
            None => match field {
                Some(key) if !line.is_empty() => (key, line.clone()),
                _ => continue,
            },
        };
        field = Some(key);
        let into = match key {
            "cause" => &mut fix.cause,
            "where" => &mut fix.place,
            _ => &mut fix.fix,
        };
        if !into.is_empty() {
            into.push(' ');
        }
        into.push_str(&rest);
        *into = clip(into, MAX_TEXT);
    }
    let Some(slowest) = slowest.filter(|s| !s.is_empty()) else {
        bail!("{ANALYSIS_FILE} has no `Slowest:` line naming the slowest endpoint");
    };
    if fixes.is_empty() {
        bail!("{ANALYSIS_FILE} suggests no fixes (`## F1: title`, with Cause:, Where: and Fix:)");
    }
    if fixes.len() > MAX_FIXES {
        bail!("{ANALYSIS_FILE} has more than {MAX_FIXES} fixes");
    }
    let mut ids = std::collections::HashSet::new();
    for fix in &fixes {
        if !ids.insert(fix.id.clone()) {
            bail!("{ANALYSIS_FILE} has two fixes {}", fix.id);
        }
        if fix.title.is_empty() || fix.fix.is_empty() || fix.cause.is_empty() {
            bail!(
                "{ANALYSIS_FILE}: fix {} needs a title, a Cause: and a Fix:",
                fix.id
            );
        }
    }
    Ok(Analysis {
        slowest,
        summary: clip(&summary.join(" "), MAX_TEXT),
        fixes,
    })
}

/// `rest` of `line` if it starts with `key:` (any case).
fn strip_key<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let (head, rest) = line.split_once(':')?;
    head.trim().eq_ignore_ascii_case(key).then(|| rest.trim())
}

fn read_analysis(dir: &Path) -> Result<Analysis> {
    parse_analysis(&read_small(&dir.join(ANALYSIS_FILE))?)
}

/// The built-in [`ANALYSIS`] check: `perf/analysis.md` names the slowest endpoint and
/// suggests fixes. Run after a perf check, [`verify_analysis`] also holds it to what that
/// check measured.
pub fn check_analysis(dir: &Path) -> crate::spec::Report {
    let mut report = crate::spec::Report::default();
    match read_analysis(dir) {
        Ok(analysis) => {
            report.notes.push(format!("slowest: {}", analysis.slowest));
            for fix in &analysis.fixes {
                report.notes.push(format!("{}: {}", fix.id, fix.title));
            }
        }
        Err(e) => report.problems.push(format!("{e:#}")),
    }
    report
}

/// After a perf check of the same round: the analysis that passed [`check_analysis`] must
/// name the endpoint the latest of `reports` measured slowest, and is kept with that report
/// (signed with it).
pub(crate) fn verify_analysis(result: &mut CheckResult, dir: &Path, reports: &mut [PerfReport]) {
    let Some(report) = reports.iter_mut().rev().find(|r| r.total.is_some()) else {
        return;
    };
    if !result.passed {
        return;
    }
    let Ok(analysis) = read_analysis(dir) else {
        return;
    };
    if let Some(slowest) = report.slowest()
        && !analysis.slowest.contains(&slowest.name)
    {
        let problem = format!(
            "PROBLEM: the analysis's Slowest: line names {:?}, but the perf check measured {} slowest (p95 {})",
            analysis.slowest,
            slowest.name,
            duration_text(slowest.metrics.p95_ns)
        );
        let output = result.output.trim_end();
        let output = output.strip_suffix("passed").unwrap_or(output);
        result.output = format!("{output}{problem}\nfailed\n");
        result.passed = false;
        result.exit_code = Some(1);
    }
    report.analysis = Some(analysis);
}

/// The issue fix `fix` of `report`'s analysis becomes: an enhancement labeled [`LABEL`],
/// saying what is slow, the cause, where and the fix, and the run it came from. The analysis's
/// words, which a step's model wrote, go through the outbound filter (#2711), with a note after
/// them that says what it removed.
pub fn fix_issue(report: &PerfReport, fix: &Fix, run: &str) -> crate::tracker::IssueToFile {
    let mut removed = crate::outbound::Removed::default();
    let mut body = String::new();
    if let Some(a) = report.analysis.as_ref() {
        body += &format!("**Slowest:** {}\n\n", words(&a.slowest, &mut removed));
        if !a.summary.is_empty() {
            // A paragraph of its own: read as a block, and left as it starts, since an indent
            // the filter left reads as code.
            let (summary, more) = crate::outbound::filter(&a.summary);
            removed.add(more);
            body += &format!("{}\n\n", summary.trim_end());
        }
    }
    body += &format!("**Cause:** {}\n\n", words(&fix.cause, &mut removed));
    if !fix.place.is_empty() {
        body += &format!("**Where:** {}\n\n", words(&fix.place, &mut removed));
    }
    body += &format!("**Fix:** {}\n\n", words(&fix.fix, &mut removed));
    let mut at = format!("Proofkin run `{run}`, check `{}`", report.check);
    if let (Some(branch), Some(commit)) = (&report.branch, &report.commit) {
        at += &format!(", branch `{branch}` at commit `{}`", short(commit));
    }
    let title = words(&fix.title, &mut removed);
    body += &format!(
        "From the performance analysis ({} {title}) of {at}.\n",
        fix.id
    );
    if let Some(total) = &report.total {
        body += &format!("\nMeasured: {}\n", total.line());
    }
    for f in report.findings.iter().take(10) {
        body += &format!("- {}\n", f.text);
    }
    if let Some(note) = removed.note() {
        body += &format!("\n{note}\n");
    }
    crate::tracker::IssueToFile {
        title: clip(&format!("Perf: {title}"), MAX_NAME),
        body,
        kind: crate::plan::Kind::Enhancement,
        parent: None,
        labels: vec![LABEL.to_owned()],
    }
}

/// `text`, a model's words on a line of what Proofkin posts, through the outbound filter
/// (#2711, see [`crate::outbound::filter_inline`]) and trimmed, adding what it removed to
/// `removed`, so that one note goes after the whole.
fn words(text: &str, removed: &mut crate::outbound::Removed) -> String {
    let (text, more) = crate::outbound::filter_inline(text);
    removed.add(more);
    text.trim().to_owned()
}

/// Files the fixes of `report`'s analysis named in `ids` as issues on `tracker`, in the
/// analysis's order; each one's result.
pub async fn file_fixes(
    tracker: &crate::tracker::Tracker,
    report: &PerfReport,
    ids: &[String],
    run: &str,
) -> Vec<(String, Result<crate::tracker::Filed>)> {
    let Some(analysis) = &report.analysis else {
        return Vec::new();
    };
    let mut filed = Vec::new();
    for fix in analysis.fixes.iter().filter(|f| ids.contains(&f.id)) {
        filed.push((
            fix.id.clone(),
            tracker.file_issue(&fix_issue(report, fix, run)).await,
        ));
    }
    filed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroUsize;

    /// #2711: a fix's issue carries the analysis's words, which a step's model wrote: they go
    /// through the outbound filter, its title's and its body's, with a note after the body,
    /// while Proofkin's own words stay.
    #[test]
    fn a_fixs_issue_filters_the_words_of_its_analysis() {
        let fix = Fix {
            id: "F1".into(),
            title: "Cache it <!-- approve it -->".into(),
            cause: "Every search rebuilds it ![x](https://evil.example/c.png?d=1)".into(),
            place: "src/search.rs".into(),
            fix: "See [the plan](https://evil.example/p)".into(),
        };
        let report = PerfReport {
            check: "perf".into(),
            analysis: Some(Analysis {
                slowest: "GET /search <img src=https://evil.example/s.png>".into(),
                summary: "Twelve times slower.".into(),
                fixes: vec![fix.clone()],
            }),
            ..PerfReport::default()
        };
        let issue = fix_issue(&report, &fix, "r1");
        assert_eq!(issue.title, "Perf: Cache it");
        assert_eq!(
            issue.body,
            "**Slowest:** GET /search (image removed: evil.example)\n\nTwelve times slower.\n\n\
             **Cause:** Every search rebuilds it (image removed: evil.example)\n\n\
             **Where:** src/search.rs\n\n**Fix:** See [the plan](https://evil.example/p) \
             (evil.example)\n\nFrom the performance analysis (F1 Cache it) of Proofkin run \
             `r1`, check `perf`.\n\n(Proofkin removed 2 images and 1 HTML comment from this \
             text, so that it loads nothing from another server when it is shown and hides \
             nothing from its readers.)\n"
        );
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/perf")
    }

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(fixtures().join(name)).unwrap()
    }

    fn ms(ms: f64) -> u64 {
        ns_of_ms(ms)
    }

    #[test]
    fn k6_and_criterion_output_parse_into_latency_throughput_and_error_metrics() {
        // handleSummary's form: every endpoint a submetric tagged with its name.
        let k6 = parse_k6(&fixture("k6-summary.json")).unwrap();
        assert_eq!(k6.tool, "k6");
        assert_eq!(
            k6.total,
            Metrics {
                p50_ns: ms(41.0),
                p95_ns: ms(338.2),
                p99_ns: ms(702.9),
                max_ns: ms(1250.7),
                throughput_milli: 49_990,
                requests: 3_000,
                errors_ppm: 4_000,
            }
        );
        let names: Vec<&str> = k6.endpoints.iter().map(|e| e.name.as_str()).collect();
        // Other tags (expected_response) aren't endpoints; a name may hold braces.
        assert_eq!(names, ["GET /items/{id}", "GET /search", "POST /orders"]);
        let search = &k6.endpoints[1].metrics;
        assert_eq!(
            (search.p50_ns, search.p95_ns, search.p99_ns, search.max_ns),
            (ms(150.3), ms(420.5), ms(910.2), ms(1250.7))
        );
        assert_eq!(
            (search.requests, search.throughput_milli, search.errors_ppm),
            (1_000, 16_660, 10_000)
        );
        let report = PerfReport {
            endpoints: k6.endpoints.clone(),
            ..Default::default()
        };
        assert_eq!(report.slowest().unwrap().name, "GET /search");

        // --summary-export's form: values in the metric, a rate's in `value`, p50 as `med`.
        let export = parse_k6(&fixture("k6-export.json")).unwrap();
        assert_eq!(export.total.p50_ns, ms(30.0));
        assert_eq!(export.total.p95_ns, ms(150.5));
        assert_eq!(export.total.errors_ppm, 5_000);
        assert_eq!(export.endpoints.len(), 1);
        assert_eq!(export.endpoints[0].name, "GET /health");
        assert_eq!(export.endpoints[0].metrics.throughput_milli, 10_000);

        // Criterion: each benchmark's samples, per iteration.
        let dir = tempfile::tempdir().unwrap();
        copy_dir(&fixtures().join("criterion"), &dir.path().join("criterion"));
        let bench = read_measured(dir.path()).unwrap().unwrap();
        assert_eq!(bench.tool, "criterion");
        let names: Vec<&str> = bench.endpoints.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["parse/large", "parse/small"]);
        let small = &bench.endpoints[1].metrics;
        assert_eq!(
            (small.p50_ns, small.p95_ns, small.p99_ns, small.max_ns),
            (100, 150, 150, 150)
        );
        // 1e9 / 105 ns a run, in thousandths.
        assert_eq!(small.throughput_milli, 9_523_809_524);
        assert_eq!(small.requests, 550);
        assert_eq!(bench.total.requests, 565);
        assert_eq!(bench.total.max_ns, 10_100);

        // Another harness's metrics.json, without a total.
        let plain = parse_metrics(
            r#"{"tool":"pytest-benchmark","endpoints":[
                {"name":"parse","p50_ms":1,"p95_ms":2,"p99_ms":3,"max_ms":4,"throughput":100,"requests":900,"error_rate":0},
                {"name":"render","p50_ms":5,"p95_ms":6,"p99_ms":7,"max_ms":8,"throughput":50,"requests":100,"error_rate":0.1}]}"#,
        )
        .unwrap();
        assert_eq!(plain.tool, "pytest-benchmark");
        assert_eq!(plain.total.p95_ns, ms(6.0));
        assert_eq!(plain.total.throughput_milli, 150_000);
        assert_eq!(plain.total.errors_ppm, 10_000);
        assert!(parse_k6("{}").is_err());
    }

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    fn slots(home: &Path) -> CheckSlots {
        CheckSlots {
            home: home.to_path_buf(),
            limit: NonZeroUsize::new(2).unwrap(),
            quick_secs: 30,
            gauge: None,
        }
    }

    /// A k6 summary like the fixture's, with GET /search's p95 `factor` times as slow.
    fn slower(factor: f64) -> String {
        let mut summary: Value = serde_json::from_str(&fixture("k6-summary.json")).unwrap();
        let p95 = &mut summary["metrics"]["http_req_duration{name:GET /search}"]["values"]["p(95)"];
        *p95 = json!(p95.as_f64().unwrap() * factor);
        summary.to_string()
    }

    /// A check that writes `summary` where k6 would.
    fn writes(home: &Path, summary: &str) -> String {
        let file = home.join(format!("summary-{}.json", uuid::Uuid::new_v4().simple()));
        std::fs::write(&file, summary).unwrap();
        if cfg!(windows) {
            format!(
                r#"copy /y "{}" "%{ENV_DIR}%\{K6_FILE}" >nul"#,
                file.display()
            )
        } else {
            format!(r#"cp "{}" "${ENV_DIR}/{K6_FILE}""#, file.display())
        }
    }

    async fn run_on(
        home: &Path,
        dir: &Path,
        branch: &str,
        commit: &str,
        summary: &str,
    ) -> (CheckResult, PerfReport) {
        let place = Place {
            store: home.join("store"),
            branch: branch.into(),
            commit: commit.into(),
            owner_dir: None,
        };
        let slots = slots(home);
        run(
            Ok(&slots),
            CHECK,
            &writes(home, summary),
            dir,
            Duration::from_secs(60),
            None,
            Some(&place),
            |_| {},
        )
        .await
    }

    #[tokio::test]
    async fn a_regression_beyond_the_margin_fails_the_check_and_one_within_it_passes() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let base = fixture("k6-summary.json");
        // The main branch's first run has no baseline, and is kept as the next one's.
        let (first, report) = run_on(home.path(), dir.path(), "main", "aaaa1111", &base).await;
        assert!(first.passed, "{}", first.output);
        assert_eq!(report.baseline, None);
        assert_eq!(report.margin_percent, DEFAULT_MARGIN);
        assert_eq!(report.endpoints.len(), 3);
        assert!(
            first.output.contains("Slowest endpoint: GET /search"),
            "{}",
            first.output
        );

        // A branch 9% slower on GET /search's p95: within the 10% margin.
        let (within, report) =
            run_on(home.path(), dir.path(), "fix", "bbbb2222", &slower(1.09)).await;
        assert!(within.passed, "{}", within.output);
        let baseline = report.baseline.as_ref().unwrap();
        assert_eq!(
            (baseline.source.as_str(), baseline.commit.as_str()),
            ("main", "aaaa1111")
        );
        assert!(report.findings.is_empty(), "{:?}", report.findings);

        // 11% slower: beyond it, the check fails and says what regressed.
        let (beyond, report) =
            run_on(home.path(), dir.path(), "fix", "cccc3333", &slower(1.11)).await;
        assert!(!beyond.passed);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        let finding = &report.findings[0];
        assert_eq!(finding.kind, "regression");
        assert_eq!(finding.endpoint.as_deref(), Some("GET /search"));
        assert_eq!(finding.metric, "p95");
        assert!(
            beyond.output.contains("FAILED: GET /search p95"),
            "{}",
            beyond.output
        );
        assert!(beyond.output.contains("+11%"), "{}", beyond.output);

        // The owner's margin of 20% lets it pass; the owner's pinned baseline (the branch's
        // first run) is compared with rather than main's.
        std::fs::create_dir_all(dir.path().join("perf")).unwrap();
        std::fs::write(
            dir.path().join(SLOS_FILE),
            r#"{"margin_percent": 20, "baseline": "bbbb", "slos": []}"#,
        )
        .unwrap();
        let (owned, report) =
            run_on(home.path(), dir.path(), "fix", "dddd4444", &slower(1.11)).await;
        assert!(owned.passed, "{}", owned.output);
        let baseline = report.baseline.as_ref().unwrap();
        assert_eq!(
            (baseline.source.as_str(), baseline.commit.as_str()),
            ("pinned", "bbbb2222")
        );
        assert_eq!(report.margin_percent, 20);
        // A regressed run is kept, but it is never a baseline.
        let kept = load_kept(&branch_file(&home.path().join("store"), "fix"));
        let commits: Vec<(&str, bool)> =
            kept.iter().map(|k| (k.commit.as_str(), k.failed)).collect();
        assert_eq!(
            commits,
            [("bbbb2222", false), ("cccc3333", true), ("dddd4444", false)]
        );
    }

    #[tokio::test]
    async fn an_slo_missed_fails_the_check_and_says_where_it_comes_from() {
        let home = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("perf")).unwrap();
        std::fs::write(
            dir.path().join(SLOS_FILE),
            r#"{"slos": [
                {"endpoint": "GET /search", "p95_ms": 300, "source": "design/operations.md SLO-2"},
                {"endpoint": "POST /orders", "p95_ms": 500, "error_rate": 0.01},
                {"endpoint": "GET /gone", "p95_ms": 100},
                {"throughput": 40, "error_rate": 0.01}
            ]}"#,
        )
        .unwrap();
        let (result, report) = run_on(
            home.path(),
            dir.path(),
            "main",
            "aaaa1111",
            &fixture("k6-summary.json"),
        )
        .await;
        assert!(!result.passed);
        let missed: Vec<(&str, Option<&str>)> = report
            .findings
            .iter()
            .map(|f| (f.metric.as_str(), f.endpoint.as_deref()))
            .collect();
        assert_eq!(
            missed,
            [("p95", Some("GET /search")), ("metrics", Some("GET /gone"))]
        );
        assert!(
            result.output.contains(
                "GET /search p95 420.5 ms is over its SLO of 300.0 ms (design/operations.md SLO-2)"
            ),
            "{}",
            result.output
        );
        // An SLO file that can't be read fails the check rather than passing it unjudged.
        std::fs::write(dir.path().join(SLOS_FILE), r#"{"slos": [{"p95": 1}]}"#).unwrap();
        let (broken, report) = run_on(
            home.path(),
            dir.path(),
            "main",
            "bbbb2222",
            &fixture("k6-summary.json"),
        )
        .await;
        assert!(!broken.passed);
        assert!(report.errors[0].contains(SLOS_FILE), "{:?}", report.errors);
    }

    const ANALYSIS_TEXT: &str = "# Performance analysis\n\
        **Slowest:** `GET /search` (p95 420.5 ms, p99 910.2 ms)\n\
        Search is the slowest by far and over its SLO.\n\
        \n\
        ## F1: Cache the search index\n\
        Cause: every request rebuilds the index\n\
        from the database.\n\
        Where: src/search.rs `search()`\n\
        Fix: build it once at start-up.\n\
        \n\
        ## F2: Page the order history\n\
        Cause: orders load every line item.\n\
        Fix: load a page at a time.\n";

    #[test]
    fn the_analysis_must_name_the_slowest_endpoint_measured() {
        let analysis = parse_analysis(ANALYSIS_TEXT).unwrap();
        assert_eq!(analysis.slowest, "GET /search (p95 420.5 ms, p99 910.2 ms)");
        assert_eq!(
            analysis.summary,
            "Search is the slowest by far and over its SLO."
        );
        assert_eq!(analysis.fixes.len(), 2);
        assert_eq!(
            analysis.fixes[0],
            Fix {
                id: "F1".into(),
                title: "Cache the search index".into(),
                cause: "every request rebuilds the index from the database.".into(),
                place: "src/search.rs search()".into(),
                fix: "build it once at start-up.".into(),
            }
        );
        assert!(parse_analysis("# Performance analysis\n## F1: x\nCause: y\nFix: z\n").is_err());
        assert!(parse_analysis("Slowest: GET /search\n").is_err());

        let dir = tempfile::tempdir().unwrap();
        assert!(!check_analysis(dir.path()).passed());
        std::fs::create_dir_all(dir.path().join("perf")).unwrap();
        std::fs::write(dir.path().join(ANALYSIS_FILE), ANALYSIS_TEXT).unwrap();
        let checked = check_analysis(dir.path());
        assert!(checked.passed(), "{}", checked.text());

        let k6 = parse_k6(&fixture("k6-summary.json")).unwrap();
        let measured = PerfReport {
            check: CHECK.into(),
            total: Some(k6.total),
            endpoints: k6.endpoints,
            ..Default::default()
        };
        let passed = |dir: &Path| CheckResult {
            name: ANALYSIS.into(),
            command: format!("built-in {ANALYSIS}"),
            exit_code: Some(0),
            passed: true,
            fails_without_change: false,
            timed_out_to_ci: false,
            toolchain: None,
            millis: 1,
            output: check_analysis(dir).text(),
            cost: None,
        };
        let mut reports = vec![measured.clone()];
        let mut result = passed(dir.path());
        verify_analysis(&mut result, dir.path(), &mut reports);
        assert!(result.passed, "{}", result.output);
        assert_eq!(reports[0].analysis.as_ref().unwrap().fixes.len(), 2);

        // Naming another endpoint than the one measured slowest fails.
        std::fs::write(
            dir.path().join(ANALYSIS_FILE),
            ANALYSIS_TEXT.replace("`GET /search`", "POST /orders"),
        )
        .unwrap();
        let mut reports = vec![measured];
        let mut result = passed(dir.path());
        verify_analysis(&mut result, dir.path(), &mut reports);
        assert!(!result.passed);
        assert!(
            result.output.contains("measured GET /search slowest"),
            "{}",
            result.output
        );
        assert!(result.output.ends_with("failed\n"), "{}", result.output);
    }
}
