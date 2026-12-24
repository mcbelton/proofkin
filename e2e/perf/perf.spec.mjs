// The web UI performance check (#3185, part of #3186): what the page costs on a boss with about
// ten times a busy live boss's data (fixture.mjs), in a headless Chromium whose page says it is
// shown (document.visibilityState "visible"), so its live updates run as they do for a person
// looking at it. It measures, through the DevTools protocol (measure.mjs):
//
// - the cold load: API requests and their bytes on the wire, by endpoint; the time to first
//   interaction; long tasks;
// - 60 s with nothing new, then 60 s of the fixture's live stream (stream.mjs): API bytes a
//   minute, by endpoint; long tasks; redraw time a minute (script, style, layout and paint);
// - opening Settings, the stand-in card, the Inbox, a plan's view and Lead from the main page:
//   requests, bytes and time;
// - the elements on the page, and whether its static files come compressed and may be cached.
//
// Each long task is named by the page's functions that ran it, from the trace's CPU profile.
// The results are held against budgets.json (report.mjs) and written as JSON and Markdown into
// e2e/perf-report/ (or $PERF_REPORT_DIR), and into the job's summary in GitHub Actions. The test
// fails only on a missed budget whose mode is fail.
//
//   cd e2e && npm run perf
//
// Its own tests, on regressions put into the page, are in regressions.spec.mjs.
import path from "node:path";
import { test, expect } from "@playwright/test";
import { startPerfAgent } from "./fixture.mjs";
import { NetworkLog, analyzeTrace, interactiveAt, liveResult, staticSummary } from "./measure.mjs";
import { REPORT_DIR, describeMissed, failing, judge, loadBudgets, writeReport } from "./report.mjs";
import { VIEWPORT, liveWindow, showTasks, shown, sleep, startTrace, stopTrace } from "./browser.mjs";
/** The quiet after the page is ready in which a long task still delays interaction. */
const INTERACTIVE_QUIET = 5000;

test.use({ viewport: VIEWPORT });

/** In the page: its elements, and the five largest parts that have an id, each the innermost
 * one that holds most of its own elements. */
function domSize() {
  const withId = [...document.querySelectorAll("[id]")].map((el) => [el, el.getElementsByTagName("*").length]);
  const counts = new Map(withId);
  const largest = withId
    .filter(([el, n]) => n >= 50 && ![...el.querySelectorAll("[id]")].some((d) => counts.get(d) >= 0.8 * n))
    .sort((a, b) => b[1] - a[1])
    .slice(0, 5)
    .map(([el, n]) => ({ selector: `#${CSS.escape(el.id)}`, elements: n }));
  return { count: document.getElementsByTagName("*").length, largest };
}

const goTo = (page, hash) => page.evaluate((h) => { location.hash = h; }, hash);

/** Back to the main page: the plan's view closed, and Settings left. */
async function backToMain(page) {
  const graph = page.locator("#graph-dialog");
  if (await graph.isVisible()) {
    await page.keyboard.press("Escape");
    await expect(graph).toBeHidden();
  }
  await goTo(page, "");
  await expect(page.locator("#settings")).toBeHidden();
  await expect(page.locator("#feed")).toBeVisible();
}

/** The screens the check opens from the main page: `prepare` (not measured) gets the page to
 * where a person starts, `open` does what they do, and `ready` waits for what they then see. */
const OPENINGS = [
  {
    name: "Settings",
    open: (page) => goTo(page, "#settings/agent"),
    ready: (page) => expect(page.locator("#settings-agent-h")).toBeVisible(),
  },
  {
    name: "Stand-in card",
    open: (page) => goTo(page, "#settings/standin"),
    ready: async (page) => {
      await expect(page.locator("#settings-standin-h")).toBeVisible();
      await expect(page.locator("#standin-messages")).not.toContainText("Loading…");
      await expect(page.locator("#standin-messages .standin-row-open").first()).toBeVisible();
    },
  },
  {
    name: "Inbox",
    open: (page) => goTo(page, "#inbox"),
    ready: async (page) => {
      await expect(page.locator("#inbox-panel")).toBeVisible();
      await expect(page.locator("#inbox-list li.inbox-request").first()).toBeVisible();
    },
  },
  {
    name: "Plan view",
    prepare: async (page, agent) => {
      await showTasks(page);
      await expect(page.locator(`#plan-graph-btn-${agent.plans.running}`)).toBeVisible();
    },
    open: (page, agent) => page.locator(`#plan-graph-btn-${agent.plans.running}`).click(),
    ready: async (page) => {
      await expect(page.locator("#graph-dialog")).toBeVisible();
      await expect(page.locator("#graph-dialog-graph svg").first()).toBeVisible();
    },
  },
  {
    name: "Lead",
    open: (page) => page.locator('[data-mode="develop"]').click(),
    ready: async (page, agent) => {
      await expect(page.locator("#develop-feed")).toBeVisible();
      await expect.poll(() => page.evaluate(() => {
        const session = developState.open;
        return { id: session?.id, total: session?.total, shown: session?.messages.length };
      }), { message: "Lead opens the newest page of the fixture's session" })
        .toEqual({ id: agent.lead, total: agent.fixture.lead_messages, shown: 20 });
    },
  },
];

// Unlike the report's peak across screens, the first view has a hard limit with no margin.
async function checkFirstView(page, agent) {
  const tasks = await page.evaluate(() => state.tasks.length);
  expect(tasks).toBeGreaterThanOrEqual(agent.fixture.tasks);
  await expect(page.locator("#peer-list .peer").first()).toBeAttached();
  await expect(page.locator("#feed .sys").first()).toBeAttached();
  const { count, largest } = await page.evaluate(domSize);
  expect(count, JSON.stringify(largest)).toBeLessThanOrEqual(5000);
  await expect(page.locator("dialog[open], dialog > :not(template), #settings > :not(template)")).toHaveCount(0);
}

test("the first view at today's volume holds at most 5,000 elements", async ({ page }) => {
  const agent = await startPerfAgent({ scale: 1 });
  try {
    await page.clock.setFixedTime(agent.nowMs);
    await page.setViewportSize({ width: 1440, height: 1000 });
    await page.addInitScript(shown);
    await page.goto(agent.link);
    await expect(page.locator("#me-name")).toHaveText("boss", { timeout: 120000 });
    await sleep(INTERACTIVE_QUIET);
    await checkFirstView(page, agent);
  } finally {
    await agent.stop();
  }
});

test("the web UI's cost on ten times a busy boss's data, held against its budgets", async ({ page }, testInfo) => {
  const agent = await startPerfAgent();
  try {
    await page.clock.setFixedTime(agent.nowMs);
    await page.addInitScript(shown);
    const cdp = await page.context().newCDPSession(page);
    const net = new NetworkLog(agent.origin);
    net.attach(cdp);
    await cdp.send("Network.enable");
    await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
    const warnings = [];
    const elements = { max: 0, where: "", largest: [], by_screen: [] };
    const countElements = async (where) => {
      const { count, largest } = await page.evaluate(domSize);
      elements.by_screen.push({ where, elements: count });
      if (count > elements.max) Object.assign(elements, { max: count, where, largest });
      return count;
    };

    // The cold load: from the link, in a new context with nothing cached, until the API is quiet
    // and the page has had its quiet time to show whether a long task still holds it.
    await startTrace(cdp);
    const from = net.now();
    await page.goto(agent.link, { waitUntil: "commit" });
    const ready = await (await page.waitForFunction(
      () => document.querySelector("#me-name")?.textContent === "boss" && performance.now(),
      undefined, { polling: "raf", timeout: 120000 },
    )).jsonValue();
    const readyAt = net.now();
    expect(await page.evaluate(() => document.visibilityState), "the page must say it is shown, so its live updates run").toBe("visible");
    const settled = await net.waitForQuiet({ since: from, quiet: 1000, cap: 30000 });
    await sleep(Math.max(0, readyAt + INTERACTIVE_QUIET - net.now()));
    const coldTrace = analyzeTrace(await stopTrace(cdp, warnings, "the cold load"), { origin: agent.origin, zero: "navigation" });
    expect(await page.evaluate(() => developState.open), "the conversation waits for the Lead tab").toBeNull();
    const timing = await page.evaluate(() => {
      const nav = performance.getEntriesByType("navigation")[0];
      const fcp = performance.getEntriesByName("first-contentful-paint")[0];
      return { dcl: nav?.domContentLoadedEventEnd ?? 0, fcp: fcp?.startTime ?? null };
    });
    const coldUse = net.usage(from, settled.at);
    const cold = {
      requests: coldUse.requests,
      api_bytes: coldUse.bytes,
      // Without the trace's long tasks, when interaction could start is unknown.
      interactive_ms: coldTrace.longest_task_ms === null
        ? null
        : interactiveAt({ ready, dcl: timing.dcl, longTasks: coldTrace.long_tasks, quiet: INTERACTIVE_QUIET }),
      ready_ms: Math.round(ready),
      fcp_ms: timing.fcp === null ? null : Math.round(timing.fcp),
      dcl_ms: Math.round(timing.dcl),
      settled_ms: Math.round(settled.at - from),
      settled_capped: settled.capped,
      endpoints: coldUse.endpoints,
      longest_task_ms: coldTrace.longest_task_ms,
      long_tasks: coldTrace.long_tasks,
      redraw: coldTrace.redraw,
    };
    const statics = staticSummary(net.staticFiles(from, net.now()));
    await checkFirstView(page, agent);
    await countElements("the main page, loaded");

    // Live updates: a minute with nothing new, then a minute of the stream, each after the page
    // is quiet, each with its own trace.
    const idle = await liveWindow({ cdp, net, agent, what: "a minute with nothing new", idle: true, warnings });
    const stream = await liveWindow({ cdp, net, agent, what: "a minute of the live stream", idle: false, warnings });
    await countElements("the main page, after a minute of the live stream");

    // Opening screens from the main page, each once the page is quiet.
    const openings = [];
    for (const opening of OPENINGS) {
      await backToMain(page);
      await opening.prepare?.(page, agent);
      await net.waitForQuiet({ quiet: 1000, cap: 15000 });
      await startTrace(cdp);
      const start = net.now();
      await opening.open(page, agent);
      await opening.ready(page, agent);
      const shownAt = net.now();
      const quiet = await net.waitForQuiet({ since: start, quiet: 1000, cap: 15000 });
      const trace = analyzeTrace(await stopTrace(cdp, warnings, `opening ${opening.name}`), { origin: agent.origin });
      const api = net.usage(start, quiet.at);
      const all = net.usage(start, quiet.at, () => true);
      openings.push({
        name: opening.name,
        requests: api.requests,
        api_bytes: api.bytes,
        bytes: all.bytes,
        ms: Math.round(Math.max(shownAt, quiet.at) - start),
        shown_ms: Math.round(shownAt - start),
        endpoints: api.endpoints,
        longest_task_ms: trace.longest_task_ms,
        long_tasks: trace.long_tasks,
        elements: await countElements(opening.name),
      });
    }

    const results = {
      version: 1,
      at: new Date().toISOString(),
      commit: process.env.GITHUB_SHA ?? null,
      fixture: agent.fixture,
      viewport: VIEWPORT,
      cold,
      live: liveResult(stream, idle),
      openings,
      elements,
      static: statics,
      warnings,
    };
    const verdicts = judge(results, loadBudgets());
    const { json, md } = writeReport(process.env.PERF_REPORT_DIR || REPORT_DIR, results, verdicts, { summary: true });
    await testInfo.attach("summary.md", { path: md, contentType: "text/markdown" });
    await testInfo.attach("results.json", { path: json, contentType: "application/json" });
    console.log(`The performance report: ${path.relative(process.cwd(), md)}`);
    const missed = describeMissed(verdicts);
    if (missed) console.log(missed);
    for (const warning of warnings) console.log(`warning: ${warning}`);
    const failed = failing(verdicts);
    expect(failed, `budgets whose mode is fail missed:\n${describeMissed(failed)}`).toEqual([]);
  } finally {
    await agent.stop();
  }
});
