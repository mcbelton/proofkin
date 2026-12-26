// The web UI performance check's budgets and report (e2e/perf/report.mjs and measure.mjs,
// #3185): a budget is missed only past its limit plus its margin, or when it wasn't measured;
// the report's command exits 1 only when a budget whose mode is fail is missed, and with
// --annotate prints a GitHub Actions warning for each missed warn budget, naming it and by how
// much; a page that reads a whole collection again every 20 s with nothing new misses the idle
// data budget, which names the endpoint and its data a minute; a long task in a trace is named by
// the page's functions that ran it, the whole heaviest path of them, from the trace's CPU profile,
// with its script and layout time; a trace that measured no task leaves the long task budgets
// unmeasured, missed as their mode says; and a missed long task budget names each kind of long
// task before a second of one kind.
//
//   node --test tests/perf_budgets.test.cjs
const test = require("node:test");
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const PERF = path.join(__dirname, "..", "e2e", "perf");
const load = (name) => import(pathToFileURL(path.join(PERF, name)).href);
const ORIGIN = "http://127.0.0.1:4100";

/** The check's own budgets, with `fail` the ids whose mode is fail. */
async function budgets(fail = []) {
  const { loadBudgets } = await load("report.mjs");
  return loadBudgets().map((b) => ({ ...b, mode: fail.includes(b.id) ? "fail" : "warn" }));
}

/** A request answered on `net`'s clock `clock`: started at `at`, headers `head` bytes, then a
 * body of `body` bytes `ms` later. */
function answer(net, clock, { id, url, at, head = 300, body, ms = 100, type = "Fetch", mime = "application/json" }) {
  clock.t = at;
  net.handle("Network.requestWillBeSent", { requestId: id, request: { url, method: "GET" }, type });
  net.handle("Network.responseReceived", {
    requestId: id, response: { status: 200, mimeType: mime, headers: {}, encodedDataLength: head },
  });
  clock.t = at + ms;
  net.handle("Network.dataReceived", { requestId: id, encodedDataLength: body });
  net.handle("Network.loadingFinished", { requestId: id, encodedDataLength: head + body });
}

/** A minute of live updates on `net` from 0: its live stream (opened before, sending a small
 * heartbeat every 15 s) and, with `rereads`, the whole task list (400 KB) read again every 20 s. */
function idleMinute(net, clock, { rereads }) {
  clock.t = -1000;
  net.handle("Network.requestWillBeSent", { requestId: "events", request: { url: `${ORIGIN}/api/events`, method: "GET" }, type: "EventSource" });
  net.handle("Network.responseReceived", {
    requestId: "events", response: { status: 200, mimeType: "text/event-stream", headers: {}, encodedDataLength: 200 },
  });
  for (let at = 0; at < 60000; at += 15000) {
    clock.t = at;
    net.handle("Network.dataReceived", { requestId: "events", encodedDataLength: 50 });
  }
  if (rereads) for (let at = 0; at < 60000; at += 20000) answer(net, clock, { id: `tasks-${at}`, url: `${ORIGIN}/api/tasks?limit=all`, at, body: 400000 });
  answer(net, clock, { id: "output", url: `${ORIGIN}/api/tasks/101/output`, at: 30000, body: 2000 });
  clock.t = 60000;
}

const EMPTY_TRACE = { tasks: 0, longest_task_ms: 0, long_tasks: [], redraw: { script: 0, style: 0, layout: 0, paint: 0, total: 0 } };

test("a budget is missed only past its limit plus its margin, or when it wasn't measured", async () => {
  const { judge } = await load("report.mjs");
  const cold = (await budgets()).filter((b) => b.id === "cold-requests");
  const [within] = judge({ cold: { requests: 16.5 } }, cold);
  assert.equal(within.allowed, 16.5);
  assert.equal(within.missed, false, "16.5 requests are within 15 and its 10% margin");
  const [missed] = judge({ cold: { requests: 16.6, endpoints: [{ endpoint: "GET /api/tasks", requests: 9, bytes: 10 }] } }, cold);
  assert.equal(missed.missed, true, "16.6 requests pass 15 and its 10% margin");
  assert.equal(missed.over_percent, 10.7);
  assert.match(missed.behind[0], /^GET \/api\/tasks: 9 requests/);
  const [unmeasured] = judge({ cold: {} }, cold);
  assert.equal(unmeasured.missed, true);
  assert.match(unmeasured.error, /cold\.requests was not measured/);
});

test("the shipped check warns for a slow 10x API answer but fails for a slow 1x answer or either long task", async () => {
  const { NetworkLog, analyzeTrace } = await load("measure.mjs");
  const { failing, judge, loadBudgets } = await load("report.mjs");
  const { scaledCounts } = await load("fixture.mjs");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perf-cold-"));
  const results = path.join(dir, "results.json");
  const loadAt = (scale, delay = 100, taskUs = 200_000) => {
    const clock = { t: 0 };
    const net = new NetworkLog(ORIGIN, () => clock.t);
    answer(net, clock, { id: "state", url: `${ORIGIN}/api/state`, at: 0, body: 40000 });
    answer(net, clock, { id: "slow", url: `${ORIGIN}/api/other?first`, at: 120, body: 1, ms: delay });
    answer(net, clock, { id: "fast", url: `${ORIGIN}/api/other?next`, at: 300, body: 1, ms: 1 });
    const thread = { pid: 7, tid: 9 };
    const trace = analyzeTrace([
      { ...thread, ph: "M", name: "thread_name", args: { name: "CrRendererMain" } },
      { ...thread, ph: "X", name: "RunTask", ts: 0, dur: taskUs },
      { ...thread, ph: "P", name: "Profile", id: "1", ts: 0, args: { data: { startTime: 0 } } },
      { ...thread, ph: "P", name: "ProfileChunk", id: "1", ts: 0, args: { data: {
        cpuProfile: { nodes: [{ id: 1, callFrame: { functionName: "blockFirstDraw", url: `${ORIGIN}/app.js` } }], samples: [1] },
        timeDeltas: [1000],
      } } },
    ]);
    const { endpoints, requests, bytes } = net.usage(0, 500);
    return { fixture: scaledCounts(scale), cold: { endpoints, requests, api_bytes: bytes, ...trace } };
  };
  try {
    const within = { ...loadAt(10), live_shaped: loadAt(1) };
    const cold = loadBudgets().filter((b) => b.per_fixture);
    assert.deepEqual(judge(within, cold).filter((v) => v.missed), [], "exactly 100 and 200 ms pass");
    const mixed = { ...loadAt(10, 122.9, 250_000), live_shaped: loadAt(1, 150) };
    assert.deepEqual(failing(judge(mixed, cold)).map((v) => v.id),
      ["live-shaped-cold-slowest-endpoint", "cold-longest-task"],
      "a slow 10x answer leaves both failures checked by regressions.spec.mjs intact");
    for (const [scale, label] of [[1, "Live-shaped (1x)"], [10, "10x"]]) {
      for (const [slow, detail, warn] of [
        [loadAt(scale, 100.001), "GET /api/other: 100.001 ms", scale === 10],
        [loadAt(scale, 100, 200_001), "200.001 ms at 0 s: blockFirstDraw", false],
      ]) {
        fs.writeFileSync(results, JSON.stringify(scale === 1 ? { ...within, live_shaped: slow } : { ...within, ...slow }));
        const run = spawnSync(process.execPath, [path.join(PERF, "report.mjs"), results, "--annotate"], { encoding: "utf8" });
        assert.equal(run.status, warn ? 0 : 1, run.stderr);
        const summary = fs.readFileSync(path.join(dir, "summary.md"), "utf8");
        const errors = run.stdout.split("\n").filter((line) => line.startsWith("::error"));
        if (warn) {
          assert.deepEqual(errors, []);
          assert.match(run.stdout, /^::warning .*::10x: Cold load: slowest API answer: 100\.001 ms.*GET \/api\/other/m);
          assert.match(summary, /10x: Cold load: slowest API answer \| 100\.001 ms \| 100 ms \(100 ms\) \| warn \|/);
          continue;
        }
        assert.equal(errors.length, 1, run.stderr);
        for (const message of [errors[0], run.stderr, summary]) {
          assert.ok(message.includes(label) && message.includes(detail), message);
        }
        console.log(run.stderr.trim());
      }
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("cold loads time stream setup on Chromium's clock and fail on missing, pending or failed answers", async () => {
  const { NetworkLog } = await load("measure.mjs");
  const { describeMissed, judge, loadBudgets } = await load("report.mjs");
  const net = new NetworkLog(ORIGIN, () => 0);
  const endpoints = loadBudgets().filter((b) => b.id === "cold-slowest-endpoint");
  const misses = () => describeMissed(judge({ cold: net.usage(0, 30000) }, endpoints));
  assert.match(misses(), /\[fail\] 10x: .*cold.endpoints was not measured/);
  assert.match(misses(), /\[fail\] Live-shaped \(1x\): .*live_shaped.cold.endpoints was not measured/);
  net.handle("Network.requestWillBeSent", {
    requestId: "stream", timestamp: 1, request: { url: `${ORIGIN}/api/events`, method: "GET" }, type: "EventSource",
  });
  assert.equal(net.inFlight(), 1);
  assert.match(misses(), /\[fail\] 10x: .*was not measured\n +GET \/api\/events: still waiting after 30,000 ms/);
  net.handle("Network.responseReceived", {
    requestId: "stream", timestamp: 1.101, response: { status: 200, mimeType: "text/event-stream" },
  });
  net.handle("Network.dataReceived", { requestId: "stream", timestamp: 16, encodedDataLength: 50 });
  assert.equal(net.inFlight(), 0);
  assert.match(misses(), /\[warn\] 10x: .*\n +GET \/api\/events: 101 ms/);
  const failed = new NetworkLog(ORIGIN, () => 0);
  failed.handle("Network.requestWillBeSent", {
    requestId: "skills", timestamp: 1, request: { url: `${ORIGIN}/api/skills`, method: "GET" },
  });
  failed.handle("Network.loadingFailed", { requestId: "skills", timestamp: 1.002 });
  const results = { cold: failed.usage(0, 1000) };
  assert.match(describeMissed(judge(results, endpoints)), /\[fail\] 10x: .*was not measured\n +GET \/api\/skills: request failed/);
});

test("the report's command exits 1 only when a budget whose mode is fail is missed", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perf-budgets-"));
  try {
    const run = (requests, mode) => {
      const results = path.join(dir, "results.json");
      const file = path.join(dir, "budgets.json");
      fs.writeFileSync(results, JSON.stringify({ cold: { requests, endpoints: [] } }));
      fs.writeFileSync(file, JSON.stringify({
        budgets: [{ id: "cold-requests", title: "Cold load: API requests", measure: "cold.requests", limit: 15, unit: "requests", margin_percent: 10, mode }],
      }));
      const out = spawnSync(process.execPath, [path.join(PERF, "report.mjs"), results, "--budgets", file, "--out", dir], {
        encoding: "utf8", env: { ...process.env, GITHUB_STEP_SUMMARY: "" },
      });
      assert.ok(fs.existsSync(path.join(dir, "summary.md")), out.stderr);
      return out;
    };
    assert.equal(run(16, "fail").status, 0, "within its margin");
    const warned = run(20, "warn");
    assert.equal(warned.status, 0, "a missed warn budget is reported only");
    assert.match(warned.stdout, /⚠️ missed by 5 requests/);
    const failed = run(20, "fail");
    assert.equal(failed.status, 1);
    assert.match(failed.stderr, /\[fail\] Cold load: API requests: 20 requests, 5 requests over its limit/);
    const saved = JSON.parse(fs.readFileSync(path.join(dir, "results.json"), "utf8"));
    assert.equal(saved.verdicts[0].missed, true, "results.json keeps the verdicts");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("with --annotate the report's command warns of each missed warn budget, naming it and by how much", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "perf-annotate-"));
  try {
    const results = path.join(dir, "results.json");
    const file = path.join(dir, "budgets.json");
    fs.writeFileSync(results, JSON.stringify({
      cold: { requests: 20, api_bytes: 100000, endpoints: [{ endpoint: "GET /api/tasks", requests: 9, bytes: 90000 }] },
      live: { idle: { bytes_per_minute: 80000, endpoints: [] } },
    }));
    const budget = (id, title, measure, limit, unit, mode, behind = []) => ({ id, title, measure, limit, unit, margin_percent: 10, mode, behind });
    fs.writeFileSync(file, JSON.stringify({
      budgets: [
        budget("cold-requests", "Cold load: API requests", "cold.requests", 15, "requests", "warn",
          [{ kind: "endpoints", from: "cold.endpoints", by: "requests" }]),
        budget("cold-api-bytes", "Cold load: API data", "cold.api_bytes", 300000, "bytes", "warn"),
        budget("live-idle-bytes", "Live, nothing new: API data a minute", "live.idle.bytes_per_minute", 50000, "bytes/min", "fail"),
        budget("elements", "Elements on the page", "elements.max", 5000, "elements", "warn"),
      ],
    }));
    const out = spawnSync(process.execPath, [path.join(PERF, "report.mjs"), results, "--budgets", file, "--annotate"], {
      encoding: "utf8", env: { ...process.env, GITHUB_STEP_SUMMARY: "" },
    });
    assert.equal(out.status, 1, "the missed fail budget still fails the command");
    const commands = out.stdout.split("\n").filter((line) => line.startsWith("::"));
    assert.deepEqual(commands, [
      "::warning title=Performance budget missed%3A Cold load%3A API requests::Cold load: API requests: 20 requests,"
        + " 5 requests over its limit of 15 requests (16.5 requests with its 10%25 margin) (+33.3%25)%0AGET /api/tasks: 9 requests, 90 KB",
      "::error title=Performance budget missed%3A Live%2C nothing new%3A API data a minute::Live, nothing new: API data a minute:"
        + " 80 KB a minute, 30 KB a minute over its limit of 50 KB a minute (55 KB a minute with its 10%25 margin) (+60%25)",
      "::warning title=Performance budget missed%3A Elements on the page::Elements on the page: elements.max was not measured",
    ], "the met API data budget has none");
    const plain = spawnSync(process.execPath, [path.join(PERF, "report.mjs"), results, "--budgets", file], {
      encoding: "utf8", env: { ...process.env, GITHUB_STEP_SUMMARY: "" },
    });
    assert.ok(!plain.stdout.split("\n").some((line) => line.startsWith("::")), "only with --annotate");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("re-reading the whole task list every 20 s with nothing new misses the idle data budget, naming it", async () => {
  const { NetworkLog, windowResult, liveResult } = await load("measure.mjs");
  const { judge, failing, describeMissed } = await load("report.mjs");
  const minute = async (rereads) => {
    const clock = { t: 0 };
    const net = new NetworkLog(ORIGIN, () => clock.t);
    idleMinute(net, clock, { rereads });
    const idle = windowResult({ net, from: 0, to: 60000, trace: EMPTY_TRACE });
    return { idle, verdicts: judge({ live: liveResult(idle, idle) }, await budgets(["live-idle-bytes"])) };
  };

  const polling = await minute(true);
  assert.deepEqual(failing(polling.verdicts).map((v) => v.id), ["live-idle-bytes"]);
  const missed = describeMissed(failing(polling.verdicts));
  assert.match(missed, /Live, nothing new: API data a minute: 1\.2 MB a minute/);
  assert.match(missed, /GET \/api\/tasks: 1\.2 MB a minute \(3 requests a minute\)/);
  assert.ok(polling.idle.endpoints.some((e) => e.endpoint === "GET /api/tasks/:id/output"), "ids are :id");
  assert.equal(polling.idle.endpoints.find((e) => e.endpoint === "GET /api/events").bytes, 200, "the open stream's heartbeats in the minute count");

  const quiet = await minute(false);
  assert.equal(quiet.idle.bytes_per_minute, 2500);
  assert.deepEqual(failing(quiet.verdicts), []);
});

test("a long task is named by the page's functions that ran it, with its script and layout time", async () => {
  const { NetworkLog, analyzeTrace, windowResult, liveResult } = await load("measure.mjs");
  const { judge, failing, markdown } = await load("report.mjs");
  const thread = { pid: 7, tid: 9 };
  const frame = (id, functionName, parent, url = `${ORIGIN}/app.js`) => ({
    id, parent, callFrame: { functionName, url, lineNumber: id * 10, columnNumber: 0 },
  });
  const events = [
    { ...thread, ph: "M", name: "thread_name", args: { name: "CrRendererMain" } },
    { pid: 7, tid: 3, ph: "M", name: "thread_name", args: { name: "Compositor" } },
    { ...thread, ph: "X", name: "RunTask", ts: 0, dur: 1_000 },
    { ...thread, ph: "X", name: "RunTask", ts: 1_000_000, dur: 120_000 },
    { ...thread, ph: "X", name: "FunctionCall", ts: 1_002_000, dur: 100_000 },
    { ...thread, ph: "X", name: "Layout", ts: 1_103_000, dur: 15_000 },
    { ...thread, ph: "X", name: "RunTask", ts: 2_000_000, dur: 8_000 },
    { ...thread, ph: "X", name: "FunctionCall", ts: 2_000_000, dur: 6_000 },
    { ...thread, ph: "P", name: "Profile", id: "0x1", ts: 1_000_000, args: { data: { startTime: 1_000_000 } } },
    {
      ...thread, ph: "P", name: "ProfileChunk", id: "0x1", ts: 1_000_000,
      args: {
        data: {
          cpuProfile: {
            nodes: [{ id: 1, callFrame: { functionName: "(root)", url: "" } }, frame(2, "onEvent", 1), frame(3, "renderTasks", 2), frame(4, "el", 3),
              { id: 5, parent: 4, callFrame: { functionName: "appendChild", url: "" } }, frame(6, "stamp", 2)],
            samples: [5, 5, 4, 4, 5, 4, 3, 6, 4, 5],
          },
          timeDeltas: [5000, 10000, 10000, 10000, 10000, 10000, 10000, 10000, 10000, 10000],
        },
      },
    },
  ];
  const trace = analyzeTrace(events, { origin: ORIGIN });
  assert.equal(trace.tasks, 3);
  assert.equal(trace.longest_task_ms, 120);
  assert.equal(trace.long_tasks.length, 1);
  const [task] = trace.long_tasks;
  assert.equal(task.name, "onEvent › renderTasks › el");
  assert.equal(task.functions[1].name, "renderTasks");
  assert.equal(task.functions[1].share, 0.9);
  assert.deepEqual(task.breakdown, { script: 100, style: 0, layout: 15, paint: 0, other: 5 });
  assert.deepEqual(trace.redraw, { script: 106, style: 0, layout: 15, paint: 0, total: 121 });

  const net = new NetworkLog(ORIGIN, () => 0);
  const stream = windowResult({ net, from: 0, to: 60000, trace });
  assert.equal(stream.redraw.per_minute.layout, 15);
  const idle = windowResult({ net, from: 0, to: 60000, trace: EMPTY_TRACE });
  const results = { live: liveResult(stream, idle) };
  const verdicts = judge(results, await budgets(["live-longest-task"]));
  assert.deepEqual(failing(verdicts).map((v) => v.id), ["live-longest-task"]);
  const report = markdown(results, verdicts);
  assert.match(report, /- 120 ms at 1 s \(stream\): onEvent › renderTasks › el \[script 100 ms, layout 15 ms, other 5 ms\]/);
  assert.match(report, /\| stream \| 1 s \| 120 ms \| onEvent › renderTasks › el \|/);
});

test("a missed long task budget names each kind of long task before a second of one kind", async () => {
  const { judge } = await load("report.mjs");
  const task = (name, ms, at) => ({ window: "stream", start_ms: at, duration_ms: ms, name, functions: [], breakdown: {} });
  // The frames each rebuild lays out are longer, and many more, than the rebuilds themselves.
  const frames = Array.from({ length: 8 }, (_, i) => task("(program)", 200 - i, i * 1000));
  const rebuild = task("source.onmessage › receiveEvent › applyEvent › renderTasks", 90, 9000);
  const results = { live: { longest_task_ms: 200, long_tasks: [...frames, rebuild] } };
  const verdict = judge(results, await budgets(["live-longest-task"])).find((v) => v.id === "live-longest-task");
  assert.equal(verdict.missed, true);
  assert.deepEqual(verdict.behind.map((line) => line.split(" ms at ")[0]), ["200", "199", "198", "197", "90"]);
  assert.match(verdict.behind[4], /^90 ms at 9 s \(stream\): source\.onmessage › receiveEvent › applyEvent › renderTasks$/);
});

test("a long task is named by the whole heaviest path of the page's functions, however deep", async () => {
  const { analyzeTrace } = await load("measure.mjs");
  const thread = { pid: 7, tid: 9 };
  const stack = ["source.onmessage", "receiveEvent", "applyEvent", "window.upsertTask", "renderTasks"];
  const nodes = [{ id: 1, callFrame: { functionName: "(root)", url: "" } },
    ...stack.map((name, i) => ({ id: i + 2, parent: i + 1, callFrame: { functionName: name, url: `${ORIGIN}/app.js`, lineNumber: i } }))];
  const trace = analyzeTrace([
    { ...thread, ph: "M", name: "thread_name", args: { name: "CrRendererMain" } },
    { ...thread, ph: "X", name: "RunTask", ts: 0, dur: 90_000 },
    { ...thread, ph: "P", name: "Profile", id: "0x1", ts: 0, args: { data: { startTime: 0 } } },
    {
      ...thread, ph: "P", name: "ProfileChunk", id: "0x1", ts: 0,
      args: { data: { cpuProfile: { nodes, samples: [6, 6, 6, 5] }, timeDeltas: [10000, 10000, 10000, 10000] } },
    },
  ], { origin: ORIGIN });
  assert.equal(trace.long_tasks[0].name, stack.join(" › "));
});

test("a trace that measured no task leaves its long task budgets unmeasured, missed as its mode says", async () => {
  const { NetworkLog, analyzeTrace, windowResult, liveResult } = await load("measure.mjs");
  const { judge, failing } = await load("report.mjs");
  const thread = { pid: 7, tid: 9 };
  const noRenderer = analyzeTrace([{ ...thread, ph: "X", name: "RunTask", ts: 0, dur: 80_000 }]);
  const noTasks = analyzeTrace([
    { ...thread, ph: "M", name: "thread_name", args: { name: "CrRendererMain" } },
    { ...thread, ph: "X", name: "Layout", ts: 0, dur: 80_000 },
  ]);
  for (const trace of [noRenderer, noTasks]) {
    assert.equal(trace.longest_task_ms, null);
    assert.deepEqual(trace.redraw, { script: null, style: null, layout: null, paint: null, total: null });
  }

  const net = new NetworkLog(ORIGIN, () => 0);
  const stream = windowResult({ net, from: 0, to: 60000, trace: noTasks });
  assert.equal(stream.redraw.per_minute.total, null);
  const idle = windowResult({ net, from: 0, to: 60000, trace: EMPTY_TRACE });
  const results = { cold: { longest_task_ms: noRenderer.longest_task_ms }, live: liveResult(stream, idle) };
  assert.equal(results.live.longest_task_ms, null, "one window measured nothing");
  const ids = ["cold-longest-task", "live-longest-task"];
  const fail = judge(results, (await budgets(ids)).filter((b) => ids.includes(b.id)));
  assert.deepEqual(failing(fail).map((v) => v.id), ["cold-longest-task", "live-shaped-cold-longest-task", "live-longest-task"]);
  assert.match(fail[0].error, /cold\.longest_task_ms was not measured/);
  const warn = judge(results, (await budgets()).filter((b) => ids.includes(b.id)));
  assert.deepEqual(warn.map((v) => v.missed), [true, true, true]);
  assert.deepEqual(failing(warn), []);
});
