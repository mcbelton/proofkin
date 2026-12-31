// The web UI performance check (#3185, part of #3186): what the page costs on a boss with about
// ten times a busy live boss's data, plus a cold load at today's volume (fixture.mjs),
// in a headless Chromium whose page says it is
// shown (document.visibilityState "visible"), so its live updates run as they do for a person
// looking at it. It measures, through the DevTools protocol (measure.mjs):
//
// - the cold load: API requests and their bytes on the wire, by endpoint; the time to first
//   interaction; long tasks;
// - on 10x, how long a state read sent just after a change waits for its refresh;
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
// A second test holds Tasks with 50 plans of 12 steps, their cards' lines drawn (#4825), to the
// same budgets for long tasks and elements. Its verdicts are in its output, not in the report.
//
//   cd e2e && npm run perf
//
// Its own tests, on regressions put into the page, are in regressions.spec.mjs.
import path from "node:path";
import { test, expect } from "@playwright/test";
import { readAfterChange, startPerfAgent } from "./fixture.mjs";
import { analyzeTrace, liveResult } from "./measure.mjs";
import { REPORT_DIR, annotations, describeMissed, describeVerdict, failing, judge, loadBudgets, writeReport } from "./report.mjs";
import { LIVE_SHAPED_VIEWPORT, VIEWPORT, coldLoad, liveWindow, showTasks, sleep, startTrace, stopTrace } from "./browser.mjs";
import { serveTasks } from "../ux/fixtures.mjs";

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

async function liveShapedLoad(browser, warnings) {
  const agent = await startPerfAgent({ scale: 1 });
  try {
    const page = await browser.newPage({ viewport: LIVE_SHAPED_VIEWPORT });
    try {
      const { cold } = await coldLoad(page, agent, warnings, "Live-shaped (1x)");
      await checkFirstView(page, agent);
      return { fixture: agent.fixture, viewport: LIVE_SHAPED_VIEWPORT, cold };
    } finally {
      await page.close();
    }
  } finally {
    await agent.stop();
  }
}

test("the web UI's budgets on a live-shaped boss and ten times its data", async ({ browser, page }, testInfo) => {
  const warnings = [];
  const liveShaped = await liveShapedLoad(browser, warnings);
  const agent = await startPerfAgent();
  try {
    const { cdp, net, cold, statics } = await coldLoad(page, agent, warnings, "10x");
    const results = {
      version: 1,
      at: new Date().toISOString(),
      commit: process.env.GITHUB_SHA ?? null,
      fixture: agent.fixture,
      viewport: VIEWPORT,
      cold,
      live_shaped: liveShaped,
      static: statics,
      warnings,
    };
    // CI can still judge both loads if a later screen fails to open.
    const dir = process.env.PERF_REPORT_DIR || REPORT_DIR;
    const budgets = loadBudgets();
    writeReport(dir, results, judge(results, budgets.filter((b) => b.per_fixture)));
    expect(await page.evaluate(() => developState.open), "the conversation waits for the Lead tab").toBeNull();
    await checkFirstView(page, agent);
    const elements = { max: 0, where: "", largest: [], by_screen: [] };
    const countElements = async (where) => {
      const { count, largest } = await page.evaluate(domSize);
      elements.by_screen.push({ where, elements: count });
      if (count > elements.max) Object.assign(elements, { max: count, where, largest });
      return count;
    };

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

    Object.assign(results, { live: liveResult(stream, idle), openings, elements });
    results.after_change = await readAfterChange(agent);
    const verdicts = judge(results, budgets);
    const { json, md } = writeReport(dir, results, verdicts, { summary: true });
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

const CARD_PLANS = 50;
const FIRST_CARD_PLAN = 900000;
const CARD_STEPS = 12;
const UPDATE_SECONDS = 20;

/** CARD_PLANS plans that run, each of CARD_STEPS steps that wait for the two and three before
 * them, as GET /api/state lists tasks: three steps done, two running and the rest waiting. */
function cardPlans(nowMs) {
  return Array.from({ length: CARD_PLANS }, (_, p) => {
    const plan = FIRST_CARD_PLAN + p;
    return Array.from({ length: CARD_STEPS }, (_, i) => {
      const status = i < 3 ? "done" : i < 5 ? "running" : "waiting";
      const started = nowMs - 300000 + i * 1000;
      return {
        id: plan * 100 + i, plan, step: `s${i}`, status, target: "builder-one:app", provider: "copilot",
        title: `Step ${i} of plan ${plan}`, prompt: `Do step ${i} of plan ${plan}.`, started_ms: started,
        ...(i > 2 ? { after: [`s${i - 3}`, `s${i - 2}`] } : {}),
        ...(status === "done" ? { finished_ms: started + 60000 } : {}),
        ...(status === "running" ? { progress: { phase: "running", text: "Reading the code" } } : {}),
      };
    });
  }).flat();
}

/** In the page: the drawing of each card of those plans that has one, by plan (from `first` on). */
const cardDrawings = (first) => Object.fromEntries([...document.querySelectorAll("#task-list .plan-group")]
  .filter((card) => Number(card.dataset.plan) >= first && card.querySelector("svg.plan-lines path"))
  .map((card) => [card.dataset.plan, card.querySelector("svg.plan-lines").innerHTML]));

test("the budgets for long tasks and elements with 50 plans of 12 steps in Tasks, their lines drawn", async ({ browser }) => {
  const warnings = [];
  const agent = await startPerfAgent({ scale: 1 });
  try {
    const page = await browser.newPage({ viewport: LIVE_SHAPED_VIEWPORT });
    try {
      const tasks = cardPlans(agent.nowMs);
      await serveTasks(page, tasks);
      const { cdp, net, cold } = await coldLoad(page, agent, warnings, "50 plans");
      const listed = () => page.evaluate((first) => state.tasks.filter((t) => t.plan >= first).length, FIRST_CARD_PLAN);
      const drawings = () => page.evaluate(cardDrawings, FIRST_CARD_PLAN);
      expect(await listed()).toBe(CARD_PLANS * CARD_STEPS);
      await checkFirstView(page, agent);
      const elements = { max: 0, where: "", largest: [] };
      const countElements = async (where) => {
        const { count, largest } = await page.evaluate(domSize);
        if (count > elements.max) Object.assign(elements, { max: count, where, largest });
      };
      await countElements("the main page, loaded");

      // The cards get the page's width, and so their lines: only those in view. Then, each second,
      // every card with lines hears of two of its steps, one of which changes its lines.
      await showTasks(page);
      await net.waitForQuiet({ quiet: 1000, cap: 15000 });
      await startTrace(cdp);
      await page.locator("#tasks-pane-max").click();
      await page.locator(`#task-list .plan-group[data-plan^="${FIRST_CARD_PLAN / 100}"] .plan-graph`).first().scrollIntoViewIfNeeded();
      await expect.poll(async () => Object.keys(await drawings()).length).toBeGreaterThan(0);
      await countElements("Tasks, its cards' lines drawn");
      let drawn = await drawings();
      const plans = Object.keys(drawn).map(Number);
      expect(plans.length, "only the cards in view have lines").toBeLessThan(CARD_PLANS);
      for (let second = 1; second <= UPDATE_SECONDS; second += 1) {
        const ends = second % 2 === 1;
        const updates = tasks.filter((t) => plans.includes(t.plan) && ["s3", "s4"].includes(t.step)).map((t) => ({
          ...t, progress: { phase: "running", text: `Reading file ${second}` },
          ...(t.step === "s4" && ends ? { status: "done", finished_ms: agent.nowMs, progress: undefined } : {}),
        }));
        await page.evaluate((all) => {
          for (const task of all) applyEvent({ type: "task", task });
        }, updates);
        await sleep(1000);
        // A card at the view's edge may leave it as the others' heights change.
        const now = await drawings();
        const both = plans.filter((plan) => now[plan] && drawn[plan]);
        expect(both.length, `cards with lines after update ${second}`).toBeGreaterThan(0);
        for (const plan of both) expect(now[plan], `plan ${plan}'s lines after update ${second}`).not.toBe(drawn[plan]);
        drawn = now;
      }
      await countElements(`Tasks, after ${UPDATE_SECONDS} s of updates`);
      const live = analyzeTrace(await stopTrace(cdp, warnings, "the updates of 50 plans"), { origin: agent.origin });
      expect(await listed(), "the plans stayed").toBe(CARD_PLANS * CARD_STEPS);

      // The limits, margins and modes of budgets.json; one cold load, so not judged per fixture.
      const budgets = loadBudgets().filter((b) => ["cold-longest-task", "live-longest-task", "elements"].includes(b.id))
        .map((b) => ({ ...b, title: `50 plans of 12 steps: ${b.title}`, per_fixture: false }));
      expect(budgets).toHaveLength(3);
      const verdicts = judge({ cold, live, elements }, budgets);
      for (const verdict of verdicts) console.log(describeVerdict(verdict));
      const missed = describeMissed(verdicts);
      if (missed) console.log(missed);
      if (process.env.GITHUB_ACTIONS) for (const line of annotations(verdicts)) console.log(line);
      for (const warning of warnings) console.log(`warning: ${warning}`);
      const failed = failing(verdicts);
      expect(failed, `budgets whose mode is fail missed:\n${describeMissed(failed)}`).toEqual([]);
    } finally {
      await page.unrouteAll({ behavior: "ignoreErrors" });
      await page.close();
    }
  } finally {
    await agent.stop();
  }
});
