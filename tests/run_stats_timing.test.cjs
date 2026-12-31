// The Performance view's "Inside its models" in a run's card (#2470): its attempts' tool calls
// by kind with the shell's classes under the shell, its model turns, its machines' load and its
// checks' builds apart from their runs, as GET /api/runs/stats gives them in runs[].timing.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

const context = loadApp({}, statement("const RUN_STATS_TOOL_KINDS"), statement("const RUN_STATS_SHELL_CLASSES"));
context.el = (tag, attrs = {}, ...children) => ({
  tag,
  attrs,
  children: children.flat().filter((child) => child !== null && child !== undefined && child !== false),
});
const { runStatsTiming } = vm.runInContext("({ runStatsTiming })", context);

const text = (node) => (typeof node === "string" ? node : `${node.attrs.text ?? ""}${node.children.map(text).join("")}`);
const all = (node, tag) => (typeof node === "string" ? [] : [
  ...(node.tag === tag ? [node] : []),
  ...node.children.flatMap((child) => all(child, tag)),
]);

const MIN = 60_000;
const GIB = 2 ** 30;

// A run whose members timed no attempt shows nothing.
assert.equal(runStatsTiming(null), null);
assert.equal(runStatsTiming(undefined), null);

const block = runStatsTiming({
  attempts: 2,
  model_ms: 50 * MIN,
  kinds: [{ kind: "shell", calls: 7, ms: 24 * MIN }, { kind: "edit", calls: 9, ms: MIN }],
  shell: [{ class: "test", calls: 4, ms: 16 * MIN }, { class: "build", calls: 3, ms: 8 * MIN }],
  provider: { turns: 25, ms: 8 * MIN, first_token_ms: MIN, retries: 1, rate_limit_wait_ms: MIN },
  load: {
    samples: 80, cpu_avg: 60, cpu_peak: 100, cpu_busy_percent: 25,
    memory_available_avg: 7 * GIB, memory_available_min: 2 * GIB, other_tasks_avg: 0.8, other_tasks_peak: 2,
  },
  checks: [{ check: "test", runs: 2, ms: 15 * MIN, build_ms: 4 * MIN, run_ms: 6 * MIN }],
});
assert.equal(block.attrs.class, "run-stats-timing");
assert.equal(text(all(block, "h4")[0]), "Inside its models (2 attempts timed): 50 min of model time");
// Each kind, the longest first as the API orders them, the shell's classes right under it.
const rows = all(block, "tbody")[0].children.map((row) => row.children.map(text));
assert.deepEqual(rows, [
  ["Shell", "7", "24 min"],
  ["Shell: test", "4", "16 min"],
  ["Shell: build", "3", "8 min"],
  ["Edits", "9", "1 min"],
]);
assert.deepEqual(all(block, "p").map(text), [
  "25 model turns for 8 min, 1 min to their first tokens, 1 retry, 1 min waiting on rate limits",
  "Load (80 samples): processor 60% on average, 100% at the most, 25% of the time at or above 90%; "
    + "memory available 7 GiB on average, 2 GiB at the least; other tasks 0.8 on average, 2 at the most",
  "Check test: 15 min in 2 runs (build 4 min, run 6 min)",
]);

// An attempt that timed no tool call, no turn and no load says so; a check whose build its
// runner didn't report has no split; a kind a newer member names reads in words.
const bare = runStatsTiming({
  attempts: 1, model_ms: 5 * MIN, kinds: [], shell: [], provider: null, load: null,
  checks: [{ check: "fmt", runs: 1, ms: 30_000, build_ms: null, run_ms: null }],
});
assert.deepEqual(all(bare, "p").map(text), ["Tool calls: none timed.", "Check fmt: 30 s in 1 run"]);
assert.equal(all(bare, "table").length, 0);
const newer = runStatsTiming({ attempts: 1, model_ms: MIN, kinds: [{ kind: "web_search", calls: 1, ms: 1_000 }] });
assert.deepEqual(all(newer, "tbody")[0].children.map((row) => text(row.children[0])), ["Web search"]);

// A run the stats say is saved (their saved_runs, #3505) opens in the page with its title,
// whether or not the runs card read its page; one the page read does too, and a run going
// or gone doesn't.
vm.runInContext(statement("const runStats ="), context);
const saved = vm.runInContext("({ runStats, runStatsSaved, runStatsTitle })", context);
context.state = { runs: [{ id: "read", title: "Read run", started_unix: 1 }, { id: "going", resumes: "read" }] };
saved.runStats.shown = { saved_runs: { older: "Older run" } };
assert.deepEqual(["older", "read", "going", "gone"].map((id) => saved.runStatsSaved(id)), [true, true, false, false]);
assert.deepEqual(["older", "read"].map((id) => saved.runStatsTitle(id)), ["Older run", "Read run"]);

console.log("ok: run stats timing");
