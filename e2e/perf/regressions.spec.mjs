// The web UI performance check's own tests (#3185, #3688): regressions put into the page by
// the test alone, caught on the fixture's boss in a headless Chromium whose page says it is shown:
//
// - a slow state request and a blocking first draw: the shipped cold-load budgets fail;
// - the whole Inbox read again every 20 s: the live idle data budget is missed, and the report
//   names GET /api/inbox with its bytes a minute;
// - renderTasks rebuilding every row of Tasks on each task event: the live long task budget is
//   missed, and the report names the long tasks and renderTasks behind them.
//
// Each live test judges its budget twice, with budgets.json's budget set to mode fail and to mode
// warn here only: in process (judge, failing) and through report.mjs's command, as CI does.
// With fail the check fails, naming the regression; with warn it reports the same and passes.
//
//   cd e2e && npm run perf:regressions
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { test, expect } from "@playwright/test";
import { startPerfAgent } from "./fixture.mjs";
import { NetworkLog, liveResult } from "./measure.mjs";
import { failing, judge, loadBudgets, writeReport } from "./report.mjs";
import { LIVE_SHAPED_VIEWPORT, VIEWPORT, coldLoad, liveWindow, showTasks, shown, sleep } from "./browser.mjs";

const REPORT = fileURLToPath(new URL("./report.mjs", import.meta.url));
/** How often the first regression reads the whole Inbox again. */
const REREAD_EVERY = 20000;

test.use({ viewport: VIEWPORT });

test("a delayed state read and a blocking cold task fail the shipped budgets on their fixtures", async ({ browser, page }, testInfo) => {
  const warnings = [];
  const results = { warnings };
  const small = await startPerfAgent({ scale: 1 });
  try {
    const first = await browser.newPage({ viewport: LIVE_SHAPED_VIEWPORT });
    try {
      await first.route(/\/api\/state(?:\?|$)/, async (route) => {
        await sleep(150);
        await route.continue();
      }, { times: 1 });
      const { cold } = await coldLoad(first, small, warnings, "Live-shaped (1x)");
      results.live_shaped = { cold, fixture: small.fixture, viewport: LIVE_SHAPED_VIEWPORT };
    } finally {
      await first.close();
    }
  } finally {
    await small.stop();
  }

  const agent = await startPerfAgent();
  try {
    await page.addInitScript({ content: `
      addEventListener("DOMContentLoaded", () => setTimeout(function blockFirstDraw() {
        const until = performance.now() + 250;
        while (performance.now() < until) {}
      }, 0));
      //# sourceURL=${agent.origin}/test-only-cold-task.js
    ` });
    const { cold } = await coldLoad(page, agent, warnings, "10x");
    Object.assign(results, { cold, fixture: agent.fixture, viewport: VIEWPORT });
  } finally {
    await agent.stop();
  }

  const verdicts = judge(results, loadBudgets());
  const { json } = writeReport(testInfo.outputPath("cold"), results, verdicts);
  const run = spawnSync(process.execPath, [REPORT, json, "--annotate"], { encoding: "utf8" });
  if (run.error) throw run.error;
  expect(run.status, run.stderr).toBe(1);
  for (const [id, label, pattern] of [
    ["live-shaped-cold-slowest-endpoint", "Live-shaped (1x)", /GET \/api\/state: [\d.,]+ ms/],
    ["cold-longest-task", "10x", /[\d.,]+ ms at .*blockFirstDraw/],
  ]) {
    const verdict = failing(verdicts).find((v) => v.id === id);
    const line = verdict?.behind.find((text) => pattern.test(text));
    expect(line, run.stderr).toBeTruthy();
    expect(verdict.title).toContain(label);
    expect(run.stderr).toContain(verdict.title);
    expect(run.stderr).toContain(line);
    console.log(`Caught: ${label}: ${line}`);
  }
});

/** In the page, before its scripts: the whole Inbox read again every `every` ms through the
 * page's own api(), as a change that polls the collection would. `window.__perfRegression`
 * counts the reads done and keeps why any failed. */
function rereadWholeInbox(every) {
  const regression = { done: 0, errors: [] };
  window.__perfRegression = regression;
  setInterval(() => {
    if (typeof api !== "function") {
      regression.errors.push("the page has no api() to read the Inbox with");
      return;
    }
    api("/api/inbox").then(
      () => { regression.done += 1; },
      (err) => { regression.errors.push(`GET /api/inbox: ${err?.message ?? err}`); },
    );
  }, every);
}

/** In the page, before its scripts: each task event the page applies (upsertTask) empties the
 * Tasks list and draws it again whole with renderTasks, whatever the page would do instead.
 * `window.__perfRegression` counts the rebuilds and says why it couldn't be put in. */
function rebuildTasksOnEachEvent() {
  const regression = { done: 0, errors: [] };
  window.__perfRegression = regression;
  // The page's scripts are deferred: they have run, and their own start hasn't, by now.
  addEventListener("DOMContentLoaded", () => {
    if (typeof upsertTask !== "function" || typeof renderTasks !== "function" || typeof state !== "object") {
      regression.errors.push("the page has no upsertTask, renderTasks or state to rebuild Tasks with");
      return;
    }
    window.upsertTask = (task) => {
      const i = state.tasks.findIndex((t) => t.id === task.id);
      if (i < 0) state.tasks.push(task);
      else state.tasks[i] = task;
      document.getElementById("task-list")?.replaceChildren();
      renderTasks();
      if (typeof syncAskTurn === "function") syncAskTurn(task);
      regression.done += 1;
    };
  });
}

const regressionNow = (page) => page.evaluate(() => ({ ...window.__perfRegression, errors: [...window.__perfRegression.errors] }));

/** Starts the fixture's agent and opens its page with `regression` (with `arg`) in it, until the
 * page shows who you are and its API is quiet. */
async function openWith(page, regression, arg) {
  const agent = await startPerfAgent();
  try {
    await page.clock.setFixedTime(agent.nowMs);
    await page.addInitScript(shown);
    await page.addInitScript(regression, arg);
    const cdp = await page.context().newCDPSession(page);
    const net = new NetworkLog(agent.origin);
    net.attach(cdp);
    await cdp.send("Network.enable");
    await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    await page.goto(agent.link, { waitUntil: "commit" });
    await expect(page.locator("#me-name")).toHaveText("boss", { timeout: 120000 });
    expect(await page.evaluate(() => document.visibilityState), "the page must say it is shown, so its live updates run").toBe("visible");
    await net.waitForQuiet({ quiet: 1000, cap: 30000 });
    return { agent, cdp, net };
  } catch (err) {
    await agent.stop();
    throw err;
  }
}

/** `id`'s budget from budgets.json, its mode set to `mode`. */
function budgetAs(id, mode) {
  const budget = loadBudgets().find((b) => b.id === id);
  if (!budget) throw new Error(`budgets.json has no budget ${id}`);
  return { ...budget, mode };
}

/**
 * Judges `results` against `budget` alone, as the check does: in process, writing the report
 * into `dir`, and again through report.mjs's command with a budgets file of that budget.
 * Returns the verdict, the budgets that fail, the report's Markdown, and the command's exit
 * status and output.
 */
function check(results, budget, dir) {
  const verdicts = judge(results, [budget]);
  const { json, md } = writeReport(dir, results, verdicts);
  const budgets = path.join(dir, "budgets.json");
  fs.writeFileSync(budgets, `${JSON.stringify({ budgets: [budget] }, null, 2)}\n`);
  const run = spawnSync(process.execPath, [REPORT, json, "--budgets", budgets, "--out", path.join(dir, "again")], { encoding: "utf8" });
  if (run.error) throw run.error;
  return {
    verdict: verdicts[0], failed: failing(verdicts), markdown: fs.readFileSync(md, "utf8"),
    status: run.status, stdout: run.stdout, stderr: run.stderr,
  };
}

/**
 * Checks that budget `id` catches what `results` measured: missed, with a line behind it that
 * `names` picks, in the report and the command's output, in both modes. With mode fail the
 * check fails (only this budget, and the command exits 1, naming it); with mode warn the same
 * is reported and the check passes (exit 0). Returns the line.
 */
async function expectCaught(testInfo, results, id, names, what) {
  const seen = {};
  for (const mode of ["fail", "warn"]) {
    const dir = testInfo.outputPath(`${id}-${mode}`);
    const c = check(results, budgetAs(id, mode), dir);
    await testInfo.attach(`summary (${mode}).md`, { path: path.join(dir, "summary.md"), contentType: "text/markdown" });
    expect(c.verdict.missed, `${id} with mode ${mode}: ${c.verdict.error ?? `measured ${c.verdict.value}, allowed ${c.verdict.allowed}`}`).toBe(true);
    const line = c.verdict.behind.find(names);
    expect(line, `${id} with mode ${mode} must name ${what}; it names:\n${c.verdict.behind.join("\n")}`).toBeTruthy();
    expect(c.markdown).toContain(line);
    expect(c.stdout).toContain(line);
    if (mode === "fail") {
      expect(c.failed.map((v) => v.id)).toEqual([id]);
      expect(c.status, c.stderr).toBe(1);
      expect(c.stderr).toContain(line);
    } else {
      expect(c.failed).toEqual([]);
      expect(c.status, c.stderr).toBe(0);
    }
    seen[mode] = { value: c.verdict.value, behind: c.verdict.behind };
  }
  expect(seen.warn, "mode warn must report what mode fail does").toEqual(seen.fail);
  return seen.fail.behind.find(names);
}

const resultsOf = (agent, regression, live, warnings) => ({
  version: 1, at: new Date().toISOString(), commit: process.env.GITHUB_SHA ?? null, fixture: agent.fixture,
  viewport: VIEWPORT, regression, live, warnings,
});

test("reading the whole Inbox again every 20 s misses the live idle data budget, naming GET /api/inbox", async ({ page }, testInfo) => {
  const { agent, cdp, net } = await openWith(page, rereadWholeInbox, REREAD_EVERY);
  try {
    const warnings = [];
    const before = await regressionNow(page);
    const idle = await liveWindow({ cdp, net, agent, what: "a minute with nothing new", idle: true, warnings });
    const after = await regressionNow(page);
    expect(after.errors, "the injected re-read must work").toEqual([]);
    expect(after.done - before.done, "the whole Inbox must be read again in the minute").toBeGreaterThanOrEqual(2);

    const inbox = idle.endpoints.find((e) => e.endpoint === "GET /api/inbox");
    expect(inbox, `the minute's endpoints: ${idle.endpoints.map((e) => e.endpoint).join(", ")}`).toBeTruthy();
    expect(inbox.requests).toBeGreaterThanOrEqual(after.done - before.done - 1);
    // The re-read alone misses the budget, whatever else the page reads.
    const allowed = budgetAs("live-idle-bytes", "fail");
    expect(inbox.bytes_per_minute).toBeGreaterThan(allowed.limit * (1 + allowed.margin_percent / 100));

    const results = resultsOf(agent, `the whole Inbox read again every ${REREAD_EVERY / 1000} s`, liveResult(null, idle), warnings);
    const line = await expectCaught(testInfo, results, "live-idle-bytes",
      (l) => /^GET \/api\/inbox: [\d.,]+ (B|KB|MB) a minute \(/.test(l), "GET /api/inbox and its bytes a minute");
    console.log(`Caught: ${line}`);
  } finally {
    await agent.stop();
  }
});

test("renderTasks rebuilding every row on each event misses the live long task budget, naming its long tasks", async ({ page }, testInfo) => {
  const { agent, cdp, net } = await openWith(page, rebuildTasksOnEachEvent);
  try {
    // Tasks drawn while they show: a hidden list waits to be drawn.
    await showTasks(page);
    const warnings = [];
    const before = await regressionNow(page);
    const stream = await liveWindow({ cdp, net, agent, what: "a minute of the live stream", idle: false, warnings });
    const after = await regressionNow(page);
    expect(after.errors, "the injected rebuild must be put in").toEqual([]);
    expect(stream.sent.progress, "the stream must send task progress").toBeGreaterThan(0);
    expect(after.done - before.done, "Tasks must be rebuilt on the stream's task events").toBeGreaterThan(0);

    const budget = budgetAs("live-longest-task", "fail");
    const long = stream.long_tasks.filter((t) => t.duration_ms > budget.limit);
    const byRenderTasks = (t) => t.name.includes("renderTasks") || t.functions.some((f) => f.name === "renderTasks");
    expect(long.filter(byRenderTasks).length, `the minute's long tasks:\n${long.map((t) => `${t.duration_ms} ms: ${t.name}`).join("\n")}`)
      .toBeGreaterThan(0);

    const results = resultsOf(agent, "renderTasks rebuilding every row of Tasks on each task event", liveResult(stream, null), warnings);
    const line = await expectCaught(testInfo, results, "live-longest-task",
      (l) => /^[\d.,]+ ms at [\d.,]+ s \(stream\): .*\brenderTasks\b/.test(l), "a long task and renderTasks behind it");
    console.log(`Caught: ${line}`);
  } finally {
    await agent.stop();
  }
});
