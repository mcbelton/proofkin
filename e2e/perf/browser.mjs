// The web UI performance check's browser side (#3185, part of #3186), shared by its specs
// (perf.spec.mjs, regressions.spec.mjs): the page told it is shown, a Chromium trace started
// and read back through the DevTools protocol, the Tasks pane shown, and a window of live
// updates measured.
import { expect } from "@playwright/test";
import { runStream } from "./stream.mjs";
import { TRACE_CATEGORIES, analyzeTrace, windowResult } from "./measure.mjs";

/** How long each window of live updates lasts: the budgets are a minute's. */
export const SECONDS = 60;
export const VIEWPORT = { width: 1440, height: 900 };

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
