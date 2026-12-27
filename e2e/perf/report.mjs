// The web UI performance check's budgets and report (#3185, part of #3186). judge() holds the
// check's results against the budgets in budgets.json: a budget is missed only when its measure
// passes its limit plus its margin, and each missed one names by how much and what is behind it
// (the endpoints, long tasks, elements or files). writeReport() writes the results with the
// verdicts as JSON and as Markdown, and adds the Markdown to the job's summary in GitHub Actions.
// Only a missed budget whose mode is fail fails the check; a missed warn budget is reported.
//
//   node e2e/perf/report.mjs [RESULTS] [--budgets FILE] [--out DIR] [--summary] [--annotate]
//       judge saved results (default e2e/perf-report/results.json) again, write the report into
//       DIR (default the results' folder), print it, add it to $GITHUB_STEP_SUMMARY with
//       --summary, print a GitHub Actions warning (or error, for mode fail) for each missed
//       budget with --annotate, and exit 1 if a budget whose mode is fail is missed, else 0
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { waited } from "./measure.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));

export const BUDGETS_FILE = path.join(here, "budgets.json");
export const REPORT_DIR = path.join(here, "..", "perf-report");

const MODES = ["warn", "fail"];

/** The budgets in `file`, each checked: an id, a measure, a numeric limit and margin, and a mode
 * of warn or fail. Throws naming the first budget that lacks one. */
export function loadBudgets(file = BUDGETS_FILE) {
  const { budgets } = JSON.parse(fs.readFileSync(file, "utf8"));
  if (!Array.isArray(budgets)) throw new Error(`${file} has no budgets list`);
  const ids = new Set();
  return budgets.map((b, i) => {
    const where = `${file}, budget ${b.id ?? i + 1}`;
    if (!b.id || ids.has(b.id)) throw new Error(`${where}: needs an id of its own`);
    ids.add(b.id);
    if (typeof b.measure !== "string") throw new Error(`${where}: needs the measure it holds, as a path into the results`);
    if (typeof b.limit !== "number" || b.limit < 0) throw new Error(`${where}: needs a limit of 0 or more`);
    if (typeof b.margin_percent !== "number" || b.margin_percent < 0) throw new Error(`${where}: needs a margin_percent of 0 or more`);
    if (!MODES.includes(b.mode)) throw new Error(`${where}: mode must be warn or fail, not ${JSON.stringify(b.mode)}`);
    for (const [fixture, mode] of Object.entries(b.fixture_modes ?? {})) {
      if (!b.per_fixture || !["10x", "1x"].includes(fixture)) throw new Error(`${where}: unexpected fixture ${fixture}`);
      if (!MODES.includes(mode)) throw new Error(`${where}: ${fixture} mode must be warn or fail, not ${JSON.stringify(mode)}`);
    }
    return { title: b.id, unit: "", behind: [], ...b };
  });
}

/** The value at dotted `at` in `value` ("live.idle.bytes_per_minute"), or undefined. */
export function valueAt(value, at) {
  return at.split(".").reduce((v, key) => (v === null || v === undefined ? undefined : v[key]), value);
}

const number = (n, digits = 0) => (typeof n === "number" && Number.isFinite(n)
  ? n.toLocaleString("en-US", { maximumFractionDigits: digits })
  : "—");

/** `bytes` in B, KB or MB (1 KB = 1,000 bytes). */
export function size(bytes) {
  if (typeof bytes !== "number" || !Number.isFinite(bytes)) return "—";
  if (Math.abs(bytes) < 1000) return `${number(bytes)} B`;
  if (Math.abs(bytes) < 1e6) return `${number(bytes / 1000, 1)} KB`;
  return `${number(bytes / 1e6, 2)} MB`;
}

/** `value` in `unit`, as the report says it. */
export function amount(value, unit) {
  if (unit === "bytes") return size(value);
  if (unit === "bytes/min") return `${size(value)} a minute`;
  if (unit === "ms") return `${number(value, 3)} ms`;
  return `${number(value, 1)}${unit ? ` ${unit}` : ""}`;
}

function describeTask(t) {
  const parts = Object.entries(t.breakdown ?? {}).filter(([, ms]) => ms >= 1).map(([k, ms]) => `${k} ${number(ms)} ms`);
  const window = t.window ? ` (${t.window})` : "";
  return `${amount(t.duration_ms, "ms")} at ${number(t.start_ms / 1000, 1)} s${window}: ${t.name}${parts.length ? ` [${parts.join(", ")}]` : ""}`;
}

function describeEndpoint(e, by) {
  const requests = `${number(e.requests)} request${e.requests === 1 ? "" : "s"}`;
  if (by === "requests") return `${e.endpoint}: ${requests}, ${size(e.bytes)}`;
  if (by === "bytes_per_minute") return `${e.endpoint}: ${size(e.bytes_per_minute)} a minute (${number(e.requests_per_minute ?? e.requests, 1)} requests a minute)`;
  if (by === "ms" && e.failure) return `${e.endpoint}: ${e.failure} (${amount(e.ms, "ms")} at most)`;
  if (by === "ms" && e.pending_ms != null) return `${e.endpoint}: still waiting after ${amount(e.pending_ms, "ms")}`;
  if (by === "ms") return `${e.endpoint}: ${amount(e.ms, "ms")} at most (${requests})`;
  return `${e.endpoint}: ${size(e.bytes)} (${requests})`;
}

function describeFile(f, missing) {
  if (missing === "compressed") return `${f.path} (${f.type || "no type"}, ${size(f.bytes)}): Content-Encoding ${f.encoding || "none"}`;
  return `${f.path} (${f.type || "no type"}): Cache-Control ${f.cache_control || "none"}${f.etag ? "" : ", no ETag"}`;
}

/** Only the 10x steady-state budget excludes change waits. Judge every read, not just
 * the slowest total. Old reports and bodyless answers still pay their full time. */
function steadyEndpoint(e, timed) {
  if (e.endpoint !== "GET /api/state" || e.failure || e.pending_ms != null) return e;
  const answers = e.state_answers;
  if (!timed && answers === undefined) return e;
  const valid = (a) => Number.isFinite(a?.ms) && a.ms >= 0 && (
    (a.refresh_wait_ms === null && a.own_ms === null && a.refresh_in_flight === null)
    || (typeof a.refresh_in_flight === "boolean" && Number.isFinite(a.refresh_wait_ms)
      && a.refresh_wait_ms >= 0 && a.refresh_wait_ms <= a.ms && a.own_ms === a.ms - a.refresh_wait_ms)
  );
  if (!Array.isArray(answers) || !answers.length || answers.length !== e.requests
      || !answers.every(valid) || Math.max(...answers.map((a) => a.ms)) !== e.ms) {
    return { ...e, failure: "incomplete state timings" };
  }
  return {
    ...e, ms: Math.max(...answers.map((a) => a.own_ms ?? a.ms)),
    refresh_wait_ms: Math.max(...answers.map((a) => a.refresh_wait_ms ?? 0)),
  };
}

function budgetValue(results, b, path) {
  const value = valueAt(results, path);
  if (!Array.isArray(value)) return value;
  const steady = (e) => steadyEndpoint(e, results.cold?.settle_ms != null);
  if (b.id === "cold-slowest-endpoint") return value.map(steady);
  // The wait the budget above leaves out.
  if (b.id === "cold-refresh-wait") return value.filter((e) => e.endpoint === "GET /api/state").map(steady);
  // A read that didn't wait never saw the change's refresh: it can't pass at 0 ms.
  if (b.id === "after-change-refresh-wait") return value.filter(waited);
  return value;
}

/** At most `n` of `list`, in its order: the first of each `kind` before a second of any, so
 * many long tasks of one kind (such as the frames a redraw lays out) don't hide another kind. */
function eachKindFirst(list, kind, n) {
  const kinds = new Set();
  const picked = new Set(list.filter((x) => !kinds.has(kind(x)) && kinds.add(kind(x))).slice(0, n));
  for (const x of list) {
    if (picked.size >= n) break;
    picked.add(x);
  }
  return list.filter((x) => picked.has(x));
}

/** Name every cold-load violation, and the top five contributors to other misses. */
function behind(results, b) {
  const lines = [];
  for (const from of b.behind ?? []) {
    const value = budgetValue(results, b, from.from);
    if (from.kind === "endpoints") {
      const key = from.by ?? "bytes";
      const list = (value ?? []).filter((e) => from.over_limit ? e.failure || e.pending_ms != null || e[key] > b.limit : e[key] > 0)
        .sort((x, y) => y[key] - x[key]);
      lines.push(...(b.per_fixture ? list : list.slice(0, 5)).map((e) => describeEndpoint(e, key)));
    } else if (from.kind === "long_tasks") {
      const list = (value ?? []).filter((t) => !from.over_limit || t.duration_ms > b.limit)
        .sort((x, y) => y.duration_ms - x.duration_ms);
      lines.push(...(b.per_fixture ? list : eachKindFirst(list, (t) => t.name, 5)).map(describeTask));
    } else if (from.kind === "elements" && value) {
      lines.push(...(value.largest ?? []).slice(0, 5).map((c) => `${c.selector}: ${number(c.elements)} elements${value.where ? ` (on ${value.where})` : ""}`));
    } else if (from.kind === "files") {
      const list = (value ?? []).filter((f) => (from.missing === "compressed" ? f.compressed === false : !f.cached));
      lines.push(...list.slice(0, 5).map((f) => describeFile(f, from.missing)));
    }
  }
  return lines;
}

/**
 * Holds `results` against `budgets` (loadBudgets'). Each verdict has the budget's id, title,
 * measure, unit, limit, margin and mode; `value`, what was measured; `allowed`, its limit plus
 * its margin; `missed`, whether the value passed what is allowed (or wasn't measured, with
 * `error` saying so); `over` and `over_percent`, by how much it passed the limit itself; and
 * `behind`, what is behind a missed one. A budget's `fixture_modes` apply only to a measured
 * value: one that wasn't measured keeps the budget's own mode.
 */
export function judge(results, budgets) {
  // Keep the original 10x paths for saved reports. Both cold loads are required, even
  // when a fixture is absent from the input to the command that rejudges the report.
  const checks = budgets.flatMap((b) => !b.per_fixture ? [b] : [
    { ...b, title: `10x: ${b.title}`, measured_mode: b.fixture_modes?.["10x"] },
    {
      ...b, id: `live-shaped-${b.id}`, title: `Live-shaped (1x): ${b.title}`, measure: `live_shaped.${b.measure}`,
      measured_mode: b.fixture_modes?.["1x"],
      behind: b.behind.map((source) => ({ ...source, from: `live_shaped.${source.from}` })),
    },
  ]);
  return checks.map((b) => {
    let value = budgetValue(results, b, b.measure);
    if (b.max) {
      value = Array.isArray(value) && value.length && value.every((e) => Number.isFinite(e[b.max]) && !e.failure && e.pending_ms == null)
        ? Math.max(...value.map((e) => e[b.max])) : null;
    }
    const allowed = b.limit + (b.limit * b.margin_percent) / 100;
    const verdict = {
      id: b.id, title: b.title, measure: b.measure, unit: b.unit, limit: b.limit, margin_percent: b.margin_percent,
      allowed, mode: b.mode, value: null, missed: true, over: null, over_percent: null, behind: [],
    };
    if (!Number.isFinite(value)) return { ...verdict, error: `${b.measure} was not measured`, behind: behind(results, b) };
    const missed = value > allowed;
    return {
      ...verdict, mode: b.measured_mode ?? b.mode, value, missed,
      over: missed ? value - b.limit : 0,
      over_percent: missed && b.limit > 0 ? Math.round(((value - b.limit) / b.limit) * 1000) / 10 : null,
      behind: missed ? behind(results, b) : [],
    };
  });
}

/** The missed budgets whose mode is fail: the check fails on these alone. */
export function failing(verdicts) {
  return verdicts.filter((v) => v.missed && v.mode === "fail");
}

/** What a verdict says in one line. */
export function describeVerdict(v) {
  if (v.error) return `${v.title}: ${v.error}`;
  const limit = amount(v.limit, v.unit) + (v.margin_percent ? ` (${amount(v.allowed, v.unit)} with its ${v.margin_percent}% margin)` : "");
  if (!v.missed) return `${v.title}: ${amount(v.value, v.unit)}, within ${limit}`;
  const percent = v.over_percent ? ` (+${v.over_percent}%)` : "";
  return `${v.title}: ${amount(v.value, v.unit)}, ${amount(v.over, v.unit)} over its limit of ${limit}${percent}`;
}

// GitHub Actions' escapes for a workflow command's message, and its properties' as well.
const commandData = (text) => String(text).replace(/%/g, "%25").replace(/\r/g, "%0D").replace(/\n/g, "%0A");
const commandProperty = (text) => commandData(text).replace(/:/g, "%3A").replace(/,/g, "%2C");

/** A GitHub Actions workflow command for each missed budget of `verdicts`: a warning for one whose
 * mode is warn, an error for one whose mode is fail. Each names the budget, says by how much it
 * was missed (or that it wasn't measured), and then what is most behind it. */
export function annotations(verdicts) {
  return verdicts.filter((v) => v.missed).map((v) => {
    const command = v.mode === "fail" ? "error" : "warning";
    const title = commandProperty(`Performance budget missed: ${v.title}`);
    const details = v.mode === "fail" ? v.behind : v.behind.slice(0, 3);
    const message = commandData([describeVerdict(v), ...details].join("\n"));
    return `::${command} title=${title}::${message}`;
  });
}

/** The missed budgets of `verdicts`, each with what is behind it, as lines for a log. */
export function describeMissed(verdicts) {
  return verdicts.filter((v) => v.missed)
    .map((v) => [`[${v.mode}] ${describeVerdict(v)}`, ...v.behind.map((line) => `    ${line}`)].join("\n"))
    .join("\n");
}

const cell = (text) => String(text).replace(/\|/g, "\\|").replace(/\n/g, " ");

function table(headers, rows) {
  if (!rows.length) return "";
  return [
    `| ${headers.join(" | ")} |`,
    `| ${headers.map(() => "---").join(" | ")} |`,
    ...rows.map((row) => `| ${row.map(cell).join(" | ")} |`),
  ].join("\n");
}

function result(v) {
  if (v.error) return v.mode === "fail" ? "❌ not measured" : "⚠️ not measured";
  if (!v.missed) return "✅ within";
  const percent = v.over_percent ? ` (+${v.over_percent}%)` : "";
  return `${v.mode === "fail" ? "❌" : "⚠️"} missed by ${amount(v.over, v.unit)}${percent}`;
}

const redrawCells = (r) => (r ? `${number(r.script)} / ${number(r.style)} / ${number(r.layout)} / ${number(r.paint)} ms` : "—");

function stateTimings(answers) {
  if (!Array.isArray(answers)) return "";
  return table(["GET /api/state", "Total", "Own time", "Refresh wait", "Refresh in flight at read"],
    answers.map((a, i) => [
      `Read ${i + 1}`, amount(a?.ms, "ms"), amount(a?.own_ms, "ms"), amount(a?.refresh_wait_ms, "ms"),
      typeof a?.refresh_in_flight === "boolean" ? (a.refresh_in_flight ? "yes" : "no") : "—",
    ]));
}

/** The report in Markdown: the budgets' table, each missed budget with what is behind it, and
 * the numbers measured. */
export function markdown(results, verdicts) {
  const out = ["## Web UI performance (#3186)", ""];
  const f = results.fixture;
  if (f) {
    out.push(`On the 10x fixture: ${number(f.tasks)} tasks, ${number(f.inbox)} Inbox requests, ${number(f.standin)} stand-in messages`
      + ` (${number(f.standin_waiting)} waiting), ${number(f.runs)} runs, ${number(f.feed)} feed items and a`
      + ` ${number(f.lead_messages)}-message Lead conversation${results.viewport ? `, at ${results.viewport.width} × ${results.viewport.height}` : ""}`
      + `${results.commit ? `, commit ${results.commit.slice(0, 12)}` : ""}.`, "");
  }
  out.push(table(["Budget", "Measured", "Limit (allowed with margin)", "Mode", "Result", "Behind it"], verdicts.map((v) => [
    v.title, v.value === null ? "—" : amount(v.value, v.unit), `${amount(v.limit, v.unit)} (${amount(v.allowed, v.unit)})`,
    v.mode, result(v), v.error ?? (v.behind.slice(0, 3).join("; ") || (v.missed ? "nothing named" : "")),
  ])), "");
  const missed = verdicts.filter((v) => v.missed);
  const failed = failing(verdicts);
  out.push(missed.length
    ? `${missed.length} budget${missed.length === 1 ? "" : "s"} missed: ${failed.length} that fail${failed.length === 1 ? "s" : ""} the check, ${missed.length - failed.length} that warn.`
    : "Every budget is met.", "");
  for (const warning of results.warnings ?? []) out.push(`> ⚠️ ${warning}`, "");
  if (missed.length) {
    out.push("### Missed budgets", "");
    for (const v of missed) {
      out.push(`- **${v.title}** (${v.mode}): ${describeVerdict(v).slice(v.title.length + 2)}`);
      for (const line of v.behind) out.push(`  - ${line}`);
    }
    out.push("");
  }
  const loads = [["10x", results], ["Live-shaped (1x)", results.live_shaped]];
  for (const [label, run] of loads) {
    const c = run?.cold;
    if (!c) continue;
    out.push(`### Cold load: ${label}`, "");
    if (run === results.live_shaped && run.fixture && run.viewport) {
      out.push(`${number(run.fixture.tasks)} tasks, ${number(run.fixture.runs)} runs at ${run.viewport.width} × ${run.viewport.height}.`, "");
    }
    if (typeof c.refresh_in_flight === "boolean") {
      out.push(`Refresh in flight before settling: **${c.refresh_in_flight ? "yes" : "no"}**.`
        + ` Boss settle time: **${amount(c.settle_ms, "ms")}**.`, "");
      if (run === results) {
        out.push("The 10x budget uses the largest own time across all answers, excluding change-refresh waits.", "");
      }
    }
    out.push(
      `Interactive at ${number(c.interactive_ms)} ms (ready at ${number(c.ready_ms)} ms, first contentful paint at`
      + ` ${c.fcp_ms === null || c.fcp_ms === undefined ? "—" : `${number(c.fcp_ms)} ms`}, DOMContentLoaded at ${number(c.dcl_ms ?? 0)} ms);`
      + ` the API quiet at ${number(c.settled_ms)} ms${c.settled_capped ? " (it never went quiet: measured up to then)" : ""}.`
      + ` ${number(c.requests)} API requests, ${size(c.api_bytes)}; longest task ${amount(c.longest_task_ms, "ms")};`
      + ` redraw (script / style / layout / paint) ${redrawCells(c.redraw)}.`, "");
    out.push(table(["Endpoint", "Requests", "Bytes", "Slowest total"], (c.endpoints ?? [])
      .map((e) => [e.endpoint, number(e.requests), size(e.bytes),
        e.pending_ms != null ? `pending after ${amount(e.pending_ms, "ms")}` : amount(e.ms, "ms")])), "");
    out.push(stateTimings(c.endpoints?.find((e) => e.endpoint === "GET /api/state")?.state_answers), "");
  }
  if (results.after_change?.state) {
    const state = results.after_change.state;
    out.push("### Read after a change: 10x", "", stateTimings(state.state_answers), "");
    if (state.failure || state.pending_ms != null) out.push(describeEndpoint(state, "ms"), "");
  }
  const live = results.live;
  if (live) {
    out.push("### Live updates", "");
    const windows = [["Stream", live.stream], ["Nothing new", live.idle]].filter(([, w]) => w);
    out.push(table(["Window", "Seconds", "API data a minute", "Requests a minute", "Longest task", "Long tasks", "Redraw a minute (script / style / layout / paint)"],
      windows.map(([name, w]) => [name, number(w.seconds, 1), size(w.bytes_per_minute), number(w.requests_per_minute, 1),
        `${number(w.longest_task_ms)} ms`, number(w.long_tasks?.length), redrawCells(w.redraw?.per_minute)])), "");
    for (const [name, w] of windows) {
      if (!w.endpoints?.length) continue;
      out.push(`${name}, by endpoint:`, "", table(["Endpoint", "Bytes a minute", "Requests a minute"],
        w.endpoints.slice(0, 10).map((e) => [e.endpoint, size(e.bytes_per_minute), number(e.requests_per_minute, 1)])), "");
    }
  }
  const tasks = [
    ...loads.flatMap(([label, run]) => (run?.cold?.long_tasks ?? []).map((t) => ({ ...t, window: `${label} cold load` }))),
    ...(live?.long_tasks ?? []),
    ...(results.openings ?? []).flatMap((o) => (o.long_tasks ?? []).map((t) => ({ ...t, window: o.name }))),
  ].sort((a, b) => b.duration_ms - a.duration_ms);
  if (tasks.length) {
    out.push("### Long tasks", "", table(["When", "Start", "Length", "Function", "Script / style / layout / paint / other"],
      tasks.slice(0, 20).map((t) => [t.window, `${number(t.start_ms / 1000, 1)} s`, amount(t.duration_ms, "ms"), t.name,
        t.breakdown ? `${redrawCells(t.breakdown).replace(" ms", "")} / ${number(t.breakdown.other)} ms` : "—"])), "");
  }
  if (results.openings?.length) {
    out.push("### Opening screens", "", table(["Screen", "Requests", "API data", "All data", "Time", "Longest task", "Elements"],
      results.openings.map((o) => [o.name, number(o.requests), size(o.api_bytes), size(o.bytes), `${number(o.ms)} ms`,
        `${number(o.longest_task_ms)} ms`, number(o.elements)])), "");
  }
  const el = results.elements;
  if (el) {
    out.push("### Elements", "", `At most ${number(el.max)} elements, on ${el.where}.`, "",
      table(["Where", "Elements"], (el.by_screen ?? []).map((s) => [s.where, number(s.elements)])), "");
  }
  const st = results.static;
  if (st) {
    out.push("### Static files", "", `${number(st.uncompressed)} not compressed, ${number(st.uncached)} not cached.`, "",
      table(["File", "Type", "Bytes", "Content-Encoding", "Cache-Control", "Compressed", "Cached"],
        (st.files ?? []).map((s) => [s.path, s.type, size(s.bytes), s.encoding || "none", s.cache_control || "none",
          s.compressed === null ? "n/a" : s.compressed ? "yes" : "no", s.cached ? "yes" : "no"])), "");
  }
  return `${out.join("\n").replace(/\n{3,}/g, "\n\n").trim()}\n`;
}

/**
 * Writes `results` with their `verdicts` into `dir` as results.json and summary.md, and, with
 * `summary` and $GITHUB_STEP_SUMMARY set, adds the Markdown to the job's summary. Returns the
 * files' paths { json, md }.
 */
export function writeReport(dir, results, verdicts, { summary = false } = {}) {
  fs.mkdirSync(dir, { recursive: true });
  const json = path.join(dir, "results.json");
  const md = path.join(dir, "summary.md");
  const { verdicts: _old, ...measured } = results;
  fs.writeFileSync(json, `${JSON.stringify({ ...measured, verdicts }, null, 2)}\n`);
  const text = markdown(measured, verdicts);
  fs.writeFileSync(md, text);
  if (summary && process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n`);
  return { json, md };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const option = (name) => {
    const at = args.indexOf(name);
    if (at < 0) return null;
    const value = args[at + 1];
    if (!value || value.startsWith("--")) throw new Error(`${name} needs a value`);
    args.splice(at, 2);
    return value;
  };
  const budgetsFile = option("--budgets") ?? BUDGETS_FILE;
  const out = option("--out");
  const summary = args.includes("--summary");
  const annotate = args.includes("--annotate");
  const file = args.find((a) => !a.startsWith("--")) ?? path.join(REPORT_DIR, "results.json");
  const results = JSON.parse(fs.readFileSync(file, "utf8"));
  const verdicts = judge(results, loadBudgets(budgetsFile));
  const { md } = writeReport(out ?? path.dirname(path.resolve(file)), results, verdicts, { summary });
  process.stdout.write(fs.readFileSync(md, "utf8"));
  if (annotate) for (const line of annotations(verdicts)) process.stdout.write(`${line}\n`);
  const failed = failing(verdicts);
  if (failed.length) {
    console.error(`\n${failed.length} budget${failed.length === 1 ? "" : "s"} whose mode is fail missed:\n${describeMissed(failed)}`);
    process.exitCode = 1;
  }
}
