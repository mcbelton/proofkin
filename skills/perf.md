---
name: perf
description: "Write load tests (k6) or benchmarks (criterion, the language's harness) for a service or library from its SLOs, then analyze what the perf check measured: what is slow, the likely causes in the code and fixes"
---
# Performance tests and their analysis

Write performance tests for the service or library in this folder, from its SLOs, then read what they measured and write an analysis. The folder's `perf` check runs them alone on the peer's machine (it takes every check slot), keeps each run's metrics by branch, and fails on a miss of an SLO or a regression from the baseline beyond the owner's margin. The built-in `perf:analysis` check proves your analysis names the endpoint the check measured slowest.

## Read first
- The SLOs: `design/operations.md` (its SLO section, from `design:ops`), and the test plan `design/test-plan.md` if present: the performance tests it names.
- The service's endpoints (`spec/openapi.json`, its routes) or the library's public API, how it starts (README, scripts) and what tests and benchmarks exist already. Extend an existing setup rather than starting another.
- `perf/slos.json` if present: the owner's SLOs, margin and pinned baseline. Never loosen it.

## SLOs: perf/slos.json
If there is none, write it from the operations plan, an SLO per endpoint it names (latencies in milliseconds, error rate as a fraction, throughput in requests a second as a floor), each with where it comes from:
```json
{
  "margin_percent": 10,
  "slos": [
    { "endpoint": "GET /search", "p95_ms": 300, "p99_ms": 800, "error_rate": 0.01, "source": "design/operations.md SLO-2" },
    { "p95_ms": 500, "throughput": 50, "source": "design/operations.md SLO-1" }
  ]
}
```
An SLO without an endpoint is for the whole run. `margin_percent` is how far a run may be worse than the baseline before it fails; `"baseline": "<commit>"` pins one (else the main branch's last run is the baseline). Those two are the owner's: don't add or change them.

## An HTTP service: k6
- `perf/load.js` (the bare `perf` check runs `k6 run perf/load.js`). It starts nothing: the service runs already (say how in `perf/README.md`), at `__ENV.BASE_URL` with a local default.
- Tag every request with its endpoint, as the SLOs name it: `http.get(`${BASE}/search?q=x`, { tags: { name: "GET /search" } })`.
- k6 lists an endpoint's own numbers only for metrics a threshold names, so declare one that always holds for each endpoint (Proofkin judges the run, not k6):
  ```js
  const endpoints = ["GET /search", "POST /orders"];
  export const options = {
    scenarios: { load: { executor: "constant-arrival-rate", rate: 50, timeUnit: "1s", duration: "1m", preAllocatedVUs: 20 } },
    thresholds: Object.fromEntries(endpoints.flatMap((e) => [
      [`http_req_duration{name:${e}}`, ["max>=0"]],
      [`http_reqs{name:${e}}`, ["count>=0"]],
      [`http_req_failed{name:${e}}`, ["rate>=0"]],
    ])),
    summaryTrendStats: ["avg", "min", "med", "max", "p(50)", "p(90)", "p(95)", "p(99)"],
  };
  ```
- Write the summary where the check reads it, with `handleSummary`:
  ```js
  export function handleSummary(data) {
    const out = { stdout: JSON.stringify(data.metrics["http_req_duration"]?.values ?? {}) + "\n" };
    if (__ENV.PROOFKIN_PERF_DIR) out[`${__ENV.PROOFKIN_PERF_DIR}/k6-summary.json`] = JSON.stringify(data);
    return out;
  }
  ```
- A load shape from the SLOs: the traffic the operations plan expects, a warm-up, then a steady rate long enough for p99 to mean something (a minute or more). No real accounts or personal data: made-up values, test data the test creates.
- If the service runs in a process the test can name, write its process ID to `${PROOFKIN_PERF_DIR}/service.pid`: the check samples that process's CPU and memory, else the check's own.

## A library: its benchmark harness
- Rust: criterion benchmarks in `benches/` (`[[bench]] harness = false`), one per public operation the SLOs or the test plan name, with the check's command `cargo bench --bench <name>`. The check reads criterion's results from `CRITERION_HOME`, which it sets.
- Another language: its usual harness (pytest-benchmark, BenchmarkDotNet, JMH, Go's `testing.B`), writing `${PROOFKIN_PERF_DIR}/metrics.json`:
  ```json
  { "tool": "pytest-benchmark", "endpoints": [ { "name": "parse", "p50_ms": 0.8, "p95_ms": 1.2, "p99_ms": 1.9, "max_ms": 3.1, "throughput": 1200, "requests": 5000, "error_rate": 0 } ] }
  ```
- A profile, where the tool gives one cheaply (a flame graph's folded stacks, `pprof -top`, `perf report --stdio`), as text in `${PROOFKIN_PERF_DIR}/profile.txt`: the check keeps its first 16 KB for the analysis.

## Analysis: perf/analysis.md
Run the `perf` check (with your checks tool if you have it): its output lists each endpoint's p50, p95, p99 and max, throughput and error rate, the CPU and memory used, the baseline and each SLO it missed. Then read the code those endpoints run, and the profile if there is one, and write:
```markdown
# Performance analysis
Slowest: GET /search (p95 420 ms, p99 910 ms)
One or two paragraphs: what is slow, against which SLO or baseline, and what the numbers show.

## F1: Cache the search index between requests
Cause: every request rebuilds the index from the database.
Where: src/search.rs `search()`
Fix: build the index once at start-up and refresh it on writes; expected p95 under 100 ms.
```
- `Slowest:` names the endpoint the check measured slowest (highest p95) exactly as the check names it: `perf:analysis` fails otherwise.
- A fix per likely cause, `F1`, `F2`…, most important first, each with `Cause:`, `Where:` (files and functions) and `Fix:` (a change someone can make). Each can become an issue on the tracker from the run's view, so make each stand on its own.
- Say what the numbers show; when a cause is a guess, say so and what would confirm it.

## Finish
- The `perf` check must run and its tests must work; a miss of an SLO or a regression is a finding, not a reason to change the SLOs, the margin, the baseline or the load. Never shorten the load to look faster.
- In your answer, list each SLO with its test and what it measured, and the analysis's fixes.
