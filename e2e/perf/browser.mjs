// The web UI performance check's browser side (#3185, part of #3186), shared by its specs
// (perf.spec.mjs, regressions.spec.mjs): the page told it is shown, a Chromium trace started
// and read back through the DevTools protocol, the Tasks pane shown, and a window of live
// updates measured.
import fs from "node:fs";
import { expect } from "@playwright/test";
import { settleBoss } from "./fixture.mjs";
import { runStream } from "./stream.mjs";
import { NetworkLog, TRACE_CATEGORIES, analyzeTrace, interactiveAt, staticSummary, windowResult } from "./measure.mjs";

/** How long each window of live updates lasts: the budgets are a minute's. */
export const SECONDS = 60;
export const VIEWPORT = { width: 1440, height: 900 };
export const LIVE_SHAPED_VIEWPORT = { width: 1440, height: 1000 };
const INTERACTIVE_QUIET = 5000;

/** In the page, before its scripts: it is shown, as a person's open tab is. */
export function shown() {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => "visible" });
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false });
}

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function startTrace(cdp) {
  await cdp.send("Tracing.start", {
    transferMode: "ReturnAsStream",
    traceConfig: { recordMode: "recordAsMuchAsPossible", includedCategories: TRACE_CATEGORIES },
  });
}

/** Ends the trace and returns its events; a trace that lost data says so in `warnings`. */
export async function stopTrace(cdp, warnings, what) {
  const complete = new Promise((resolve) => cdp.once("Tracing.tracingComplete", resolve));
  await cdp.send("Tracing.end");
  const { stream, dataLossOccurred } = await complete;
  if (dataLossOccurred) warnings.push(`The trace of ${what} lost data: its long tasks and redraw time may be short.`);
  const parts = [];
  for (;;) {
    const { data, eof, base64Encoded } = await cdp.send("IO.read", { handle: stream, size: 1 << 20 });
    parts.push(Buffer.from(data, base64Encoded ? "base64" : "utf8"));
    if (eof) break;
  }
  await cdp.send("IO.close", { handle: stream });
  const parsed = JSON.parse(Buffer.concat(parts).toString("utf8"));
  return Array.isArray(parsed) ? parsed : parsed.traceEvents ?? [];
}

/** A page of text alone in the web UI's fonts (ui/app.css's --font and --mono), in the weights
 * it uses, with symbols that may come from another font. */
function fontSample() {
  const css = fs.readFileSync(new URL("../../ui/app.css", import.meta.url), "utf8");
  const samples = ["font", "mono"].map((name) => {
    const family = css.match(new RegExp(`^\\s*--${name}:\\s*([^;]+);`, "m"))?.[1];
    if (!family) throw new Error(`ui/app.css sets no --${name}`);
    return [400, 600, 700].map((weight) => `<p style='font: ${weight} 14px ${family}'>Proofkin 0123 … · › ▾ ▸ ✓ →</p>`).join("");
  });
  return `<!doctype html><meta charset="utf-8">${samples.join("")}`;
}

/** Has `browser` find and load the fonts, once in its life, before a load is measured: else the
 * first page it lays out pays for that, whatever is on it, and later ones don't. It draws in a
 * context of its own and asks the agent for nothing, so the measured page still starts cold. */
async function loadFonts(browser) {
  const context = await browser.newContext();
  try {
    const page = await context.newPage();
    await page.setContent(fontSample());
    await page.evaluate(() => document.body.getBoundingClientRect().height);
  } finally {
    await context.close();
  }
}

/** From the link in a fresh context through the first draw and its quiet window.
 * Wait for late API calls too, including ones started during the five seconds. */
export async function coldLoad(page, agent, warnings, label) {
  await loadFonts(page.context().browser());
  await page.clock.setFixedTime(agent.nowMs);
  await page.addInitScript(shown);
  const cdp = await page.context().newCDPSession(page);
  const net = new NetworkLog(agent.origin);
  net.attach(cdp);
  await cdp.send("Network.enable");
  await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true });
  const before = await settleBoss(agent);
  await startTrace(cdp);
  const from = net.now();
  await page.goto(agent.link, { waitUntil: "commit" });
  const ready = await (await page.waitForFunction(
    () => document.querySelector("#me-name")?.textContent === "boss" && performance.now(),
    undefined, { polling: "raf", timeout: 120000 },
  )).jsonValue();
  expect(await page.evaluate(() => document.visibilityState), "the page must say it is shown").toBe("visible");
  await sleep(INTERACTIVE_QUIET);
  const settled = await net.waitForQuiet({ since: from, quiet: 1000, cap: 30000 });
  const trace = analyzeTrace(await stopTrace(cdp, warnings, `${label} cold load`), { origin: agent.origin, zero: "navigation" });
  await net.readStateTimings(cdp, from, settled.at);
  const use = net.usage(from, settled.at);
  const timing = await page.evaluate(() => {
    const nav = performance.getEntriesByType("navigation")[0];
    const fcp = performance.getEntriesByName("first-contentful-paint")[0];
    return { dcl: nav?.domContentLoadedEventEnd ?? 0, fcp: fcp?.startTime ?? null };
  });
  const cold = {
    ...before,
    requests: use.requests,
    api_bytes: use.bytes,
    interactive_ms: trace.longest_task_ms === null
      ? null
      : interactiveAt({ ready, dcl: timing.dcl, longTasks: trace.long_tasks, quiet: INTERACTIVE_QUIET }),
    ready_ms: Math.round(ready),
    fcp_ms: timing.fcp === null ? null : Math.round(timing.fcp),
    dcl_ms: Math.round(timing.dcl),
    settled_ms: Math.round(settled.at - from),
    settled_capped: settled.capped,
    endpoints: use.endpoints,
    longest_task_ms: trace.longest_task_ms,
    long_tasks: trace.long_tasks,
    redraw: trace.redraw,
  };
  return { cdp, net, cold, statics: staticSummary(net.staticFiles(from, net.now())) };
}

/** Shows the Tasks pane, folded or behind its tab. */
export async function showTasks(page) {
  const tab = page.locator("#tasks-pane-tab");
  if (await tab.isVisible()) await tab.click();
  const toggle = page.locator("#tasks-pane .pane-toggle");
  if ((await toggle.isVisible()) && (await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
  await expect(page.locator("#tasks-pane")).toBeVisible();
}

/**
 * One window of live updates on `agent`'s page, once the page is quiet: `seconds` of the
 * fixture's stream, or of nothing new with `idle`, under its own trace. Returns windowResult's
 * numbers; a trace that lost data says so in `warnings`, as `what`.
 */
export async function liveWindow({ cdp, net, agent, what, idle, seconds = SECONDS, warnings }) {
  await net.waitForQuiet({ quiet: 1000, cap: 15000 });
  await startTrace(cdp);
  const start = net.now();
  const sent = await runStream(agent, { seconds, idle });
  const end = net.now();
  const trace = analyzeTrace(await stopTrace(cdp, warnings, what), { origin: agent.origin });
  return windowResult({ net, from: start, to: end, trace, sent });
}
