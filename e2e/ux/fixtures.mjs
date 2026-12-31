// The UX check's fixtures: `agent`, the test agent (agent/start.mjs), started once for each
// worker and stopped when it ends; `signedIn`, the page opened with the agent's link; and
// `squadsAgent` and `squadsSignedIn`, the same for a test agent of its own whose squads file has
// New from an idea's long squad (idea.mjs), started only in a worker that runs a screen naming
// it (`agent: "squads"` in screens.mjs), so no other screen sees the squad.
//
// Every test also gets `pageErrors` (page-errors.mjs): an uncaught error in the page, or a
// script of the page that fails to load, fails the test once it ends, and the page's console
// errors are listed in its output. It watches the context of the test's `page`; a test that
// makes a context of its own (browser.newContext()) passes it to pageErrors.watch().
import { test as base, expect } from "@playwright/test";
import { startAgent } from "../agent/start.mjs";
import { LONG_SQUAD } from "./idea.mjs";
import { PageErrors } from "./page-errors.mjs";

/** Starts a test agent with `options` (startAgent's) for the worker, and stops it when it ends. */
const workerAgent = (options) => [
  // eslint-disable-next-line no-empty-pattern
  async ({}, use) => {
    const agent = await startAgent(options);
    try {
      await use(agent);
    } finally {
      await agent.stop();
    }
  },
  { scope: "worker", timeout: 300000 },
];

/** Opens `agent`'s page signed in. */
async function signIn(page, agent) {
  await page.goto(agent.link);
  await expect(page.locator("#me-name")).toHaveText("boss");
  return page;
}

const HIDE_SCROLLBARS = "--hide-scrollbars";

/** Runs in each page and frame before its scripts. Playwright hides a headless browser's
 * scrollbars, but Chromium still keeps the space `scrollbar-gutter: stable` asks for: a page
 * 15 px narrower than its window with no scrollbar to show for it, which no one's browser draws
 * (a phone's scrollbars lie over the page and keep no space). A constructed style sheet, as the
 * page's CSP refuses an inline one. */
function dropPageGutter() {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync("html { scrollbar-gutter: auto !important; }");
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
}

export const test = base.extend({
  // Automatic, so a test with a context of its own has it too; it reports after the test's
  // pages and contexts have closed, as `context` below depends on it.
  pageErrors: [
    // eslint-disable-next-line no-empty-pattern
    async ({}, use, testInfo) => {
      const errors = new PageErrors();
      await use(errors);
      await errors.report(testInfo);
    },
    { auto: true },
  ],
  // A test that shows the scrollbars (page-scroll.spec.mjs) has the space kept for them too.
  context: async ({ context, pageErrors, launchOptions }, use) => {
    const shown = launchOptions.ignoreDefaultArgs;
    if (!(Array.isArray(shown) && shown.includes(HIDE_SCROLLBARS))) await context.addInitScript(dropPageGutter);
    await use(pageErrors.watch(context));
  },
  agent: workerAgent(),
  squadsAgent: workerAgent({
    squads: [{ name: LONG_SQUAD.name, members: LONG_SQUAD.members.map((m) => m.name) }],
  }),
  signedIn: async ({ page, agent }, use) => use(await signIn(page, agent)),
  squadsSignedIn: async ({ page, squadsAgent }, use) => use(await signIn(page, squadsAgent)),
});

export { expect };

/** A plan whose card has every kind of line (#4825), for the UX check: `draft-release-rule` fans
 * out into three steps that `publish-release` waits for again, which names the first too (its
 * other steps imply that, so it has no line); one step has nothing to do with the rest; and some
 * are done, one runs and some haven't started. The seed's running plan has no step on its own.
 * Each step: [name, status, peer:folder, the steps it waits for]. */
export const CARD_PLAN = {
  id: 48250,
  steps: [
    ["draft-release-rule", "done", "builder-one:app"],
    ["check-release-dates", "done", "builder-two:web", "draft-release-rule"],
    ["write-release-notes", "running", "builder-one:app", "draft-release-rule"],
    ["update-upgrade-guide", "waiting", "review-bot-3:app", "draft-release-rule"],
    ["publish-release", "waiting", "builder-two:web",
      "check-release-dates", "write-release-notes", "update-upgrade-guide", "draft-release-rule"],
    ["refresh-team-page", "waiting", "builder-two:web"],
  ],
  /** The steps in the order the card has them, each with what a narrow card says it waits for. */
  listed: [
    ["draft-release-rule", null],
    ["refresh-team-page", null],
    ["check-release-dates", "after draft-release-rule"],
    ["write-release-notes", "after draft-release-rule"],
    ["update-upgrade-guide", "after draft-release-rule"],
    ["publish-release", "after check-release-dates, write-release-notes and update-upgrade-guide"],
  ],
};

/** CARD_PLAN's tasks, as GET /api/state lists them. */
function cardPlanTasks(now) {
  const { id: plan, steps } = CARD_PLAN;
  return steps.map(([step, status, target, ...after], i) => ({
    id: plan * 100 + i, plan, step, status, target, after, provider: "copilot",
    title: `${step.replaceAll("-", " ")} for release 2.4`,
    prompt: `Do ${step.replaceAll("-", " ")} for release 2.4.`,
    started_ms: now - (30 - i) * 60e3,
    ...(status === "done" ? { finished_ms: now - (20 - i) * 60e3 } : {}),
    ...(status === "running" ? { progress: { phase: "running", text: "Reading what changed since 2.3" } } : {}),
  }));
}

/** Adds `tasks` to those `page` reads of its agent from its next load on. What the page reads later
 * is only what changed, which leaves them as they are. */
export async function serveTasks(page, tasks) {
  await page.route((url) => url.pathname === "/api/state", async (route) => {
    const response = await route.fetch();
    if (response.status() !== 200) return route.fulfill({ response });
    const json = await response.json();
    if (json.full === false) return route.fulfill({ response, json });
    for (const list of ["tasks", "items"]) if (Array.isArray(json[list])) json[list] = [...json[list], ...tasks];
    return route.fulfill({ response, json });
  });
}

/** Adds CARD_PLAN to the tasks `page` reads of its agent, and loads the page again, as it is open
 * already. */
export async function serveCardPlan(page) {
  await serveTasks(page, cardPlanTasks(Date.now()));
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
}

/** The failures of the plan's card `root` in the form its width asks for (#4825), run in the page
 * (page.evaluate) like checks.mjs: a wide card draws its lines and says no step's words; a narrow
 * one lists its steps one under the other, each with the words, draws nothing and has nothing
 * past its side. */
export function planCardForm({ root }) {
  const found = [];
  const fail = (element, measurement) => found.push({ check: "plan-card", element, measurement });
  const graph = document.querySelector(root)?.querySelector(".plan-graph");
  if (!graph) return [{ check: "plan-card", element: `${root} .plan-graph`, measurement: "isn't on the page" }];
  const list = getComputedStyle(graph).flexDirection === "column";
  const lines = graph.querySelectorAll("svg.plan-lines path").length;
  if (list && lines) fail("svg.plan-lines", `${lines} paths in a list`);
  if (!list && !lines) fail("svg.plan-lines", "no line between its steps");
  if (list && graph.scrollWidth > graph.clientWidth) {
    fail("ol.plan-graph", `its steps are ${graph.scrollWidth} px wide in ${graph.clientWidth} px`);
  }
  let above = null;
  for (const chip of graph.querySelectorAll(".step-chip")) {
    const name = `step ${chip.querySelector(".mono").textContent}`;
    const after = chip.getAttribute("data-after");
    const { content } = getComputedStyle(chip, "::after");
    const says = content !== "none" && content !== "normal";
    if (says !== (list && after !== null)) fail(name, `${says ? "shows" : "doesn't show"} what it waits for`);
    const box = chip.getBoundingClientRect();
    if (list && above && (box.top < above.bottom || Math.abs(box.left - above.left) > 1)) {
      fail(name, "isn't under the step before it");
    }
    above = box;
  }
  return found;
}
