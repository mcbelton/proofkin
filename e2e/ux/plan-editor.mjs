// The full-size plan editor as a page of its own (#2671): opened by its address, #plan/edit, and
// by each view's (#plan/edit/builder, /text, /describe and /graph), never through a dialog, at a
// laptop's window and a phone's. On arrival the page's heading has the focus and the address's
// view is the one chosen. With a long plan, the screen is measured as the owner sees it, by the
// UX check's checks and by planEditorFooter: Run plan, in the page's sticky footer, stays in the
// window whole, uncovered, wherever the page and its parts are scrolled.
//
// planEditorFooter is the screens' own assertion, run in the page (page.evaluate) like
// checks.mjs, and self-contained (Playwright sends its source to the page).
import { expect } from "@playwright/test";

/** The window sizes the page is checked at: a laptop's and a phone's. */
export const PLAN_EDITOR_SIZES = [
  { width: 1366, height: 768 },
  { width: 390, height: 844 },
];

/** The editor's views, by their address and their name on the page. */
export const PLAN_EDITOR_VIEWS = [
  { view: "builder", name: "Builder" },
  { view: "text", name: "Text" },
  { view: "describe", name: "Describe" },
  { view: "graph", name: "Graph" },
];

/** The lines of a plan from which the Builder's cards are taller than either window. */
export const LONG_PLAN_LINES = 12;

const PLACES = ["@builder-one:app", "@builder-two:web", "@review-bot-3:app"];

/** A plan of LONG_PLAN_LINES steps on the test agent's peers (seed.mjs), each after the one
 * before, with hyphenated names. */
export const LONG_PLAN = Array.from({ length: LONG_PLAN_LINES }, (_, i) => {
  const name = `release-checklist-part-${String(i + 1).padStart(2, "0")}`;
  const after = i ? ` after release-checklist-part-${String(i).padStart(2, "0")}` : "";
  return `${name}${after} ${PLACES[i % PLACES.length]} Write part ${i + 1} of the release checklist`;
}).join("\n");

/** The page's address for `view`, or the editor's own with none. */
export const planEditorAddress = (view = null) => (view ? `#plan/edit/${view}` : "#plan/edit");

/**
 * Opens the plan editor by its address (planEditorAddress(view)), as a link or the browser's
 * history does, and checks the arrival: the page shows, no dialog is open, the page's heading
 * has the focus, and the address's view is checked. With `plan`, then types it in the Text view
 * and goes back to `view` by its radio, its address following, and the plan's text never in it;
 * the page shown from its top once its check has its answer.
 */
export async function openPlanEditor(page, { view = null, plan = null } = {}) {
  await page.evaluate((h) => { location.hash = h; }, planEditorAddress(view));
  const root = page.locator("#plan-editor-page");
  await expect(root).toBeVisible();
  // A page, not a dialog: nothing modal on top, and the page in none.
  await expect(page.locator("dialog[open]")).toHaveCount(0);
  expect(await root.evaluate((el) => el.closest("dialog") === null), "#plan-editor-page is inside a dialog").toBe(true);
  const heading = root.locator(":is(h1, h2)").first();
  await expect(heading).toHaveText(/\S/);
  await expect(heading).toBeFocused();
  const radio = (v) => page.locator(`#plan-view [data-view="${v}"]`);
  const shown = view ?? (await page.locator("#plan-editor-body").getAttribute("data-view"));
  expect(PLAN_EDITOR_VIEWS.map((v) => v.view), `#plan/edit opens on the view "${shown}"`).toContain(shown);
  await expect(radio(shown)).toHaveAttribute("aria-checked", "true");
  await expect(page.locator("#plan-editor-body")).toHaveAttribute("data-view", shown);
  if (!plan) return;

  if (shown !== "text") await radio("text").click();
  await expect(page.locator("#plan-editor-text")).toBeVisible();
  await page.locator("#plan-editor-text").fill(plan);
  if (shown !== "text") await radio(shown).click();
  await expect(radio(shown)).toHaveAttribute("aria-checked", "true");
  await expect(page.locator("#plan-editor-body")).toHaveAttribute("data-view", shown);
  // The address names the editor and its view, never the plan's text.
  await expect.poll(() => page.evaluate(() => location.hash)).toBe(planEditorAddress(shown));
  const address = await page.evaluate(() => decodeURIComponent(location.href));
  expect(address, "the address holds the plan's text").not.toContain("release-checklist");
  if (shown === "describe") {
    await expect(page.locator("#plan-describe")).toBeVisible();
    // Its providers' answer: the test agent has none, which the form says under it.
    await expect.poll(() => page.evaluate(() => Boolean(document.querySelector("#plan-draft-error").textContent.trim()
      || document.querySelector("#plan-draft-provider").options.length))).toBe(true);
  } else {
    await expect(page.locator("#plan-editor-check")).toBeVisible();
    await expect(page.locator("#plan-editor-check")).not.toContainText("Checking the plan");
  }
  // The drawing itself (.pg-svg), not the first icon of its legend, which waits hidden in About.
  if (shown === "graph") await expect(page.locator("#plan-editor-graph .pg-svg")).toBeVisible();
  // Shown from its top, as a person who opened it sees it.
  await root.evaluate((el) => {
    for (let at = el; at; at = at.parentElement) at.scrollTop = 0;
    for (const inner of el.querySelectorAll("*")) inner.scrollTop = 0;
    document.scrollingElement.scrollTop = 0;
  });
}

/**
 * The failures of the plan editor page's footer under `root`: with the page and each part of it
 * that scrolls at its top, its middle and its end, Run plan (#plan-editor-run) is in the window
 * whole and nothing covers its middle, so its footer stays in view (sticky). In the Builder view
 * of a plan of LONG_PLAN_LINES lines or more, something must scroll, or the check can't see that.
 * Describe drafts a plan with its own buttons: Run plan may be hidden there, and nowhere else.
 */
export function planEditorFooter({ root = "#plan-editor-page", slack = 1, longPlan = 12 } = {}) {
  // longPlan is LONG_PLAN_LINES: Playwright sends this function to the page without the module.
  const scope = document.querySelector(root);
  if (!scope) return [{ check: "plan-editor-footer", element: root, measurement: "isn't on the page" }];
  const failures = [];
  const seen = new Set();
  const fail = (element, kind, measurement) => {
    // One failure of each kind: the same fault at every scroll position says nothing more.
    if (seen.has(`${element} ${kind}`)) return;
    seen.add(`${element} ${kind}`);
    failures.push({ check: "plan-editor-footer", element, measurement });
  };
  const round = (n) => Math.round(n * 10) / 10;
  const shown = (el) => el.getClientRects().length > 0 && !el.closest("[hidden]");
  const doc = document.scrollingElement ?? document.documentElement;
  const name = (el) => (el === doc ? "the page"
    : el.id ? `#${el.id}` : `${el.localName}${[...el.classList].map((c) => `.${c}`).join("")}`);
  const view = scope.querySelector("#plan-editor-body")?.dataset.view ?? "unknown";
  const run = scope.querySelector("#plan-editor-run");
  if (!run || !shown(run)) {
    if (view !== "describe") fail("#plan-editor-run", "shown", `Run plan isn't shown in the ${view} view`);
    return failures;
  }

  // What scrolls: the page, the page's ancestors, the page and its parts; never a field, which
  // scrolls its own text.
  const FIELDS = new Set(["input", "textarea", "select", "option"]);
  const clipped = (el) => /(hidden|clip)/.test(getComputedStyle(el).overflowY);
  const scrolls = (el) => {
    if (el.scrollHeight - el.clientHeight <= slack) return false;
    if (el === doc) return !clipped(document.documentElement) && !clipped(document.body);
    return !FIELDS.has(el.localName) && shown(el) && /(auto|scroll)/.test(getComputedStyle(el).overflowY);
  };
  const ancestors = [];
  for (let at = scope.parentElement; at; at = at.parentElement) ancestors.push(at);
  const scrollers = [...new Set([doc, ...ancestors, scope, ...scope.querySelectorAll("*")])].filter(scrolls);

  const lines = (scope.querySelector("#plan-editor-text")?.value ?? "").split("\n").filter((l) => l.trim()).length;
  if (view === "builder" && lines >= longPlan && !scrollers.length) {
    fail(root, "scrolls", `nothing scrolls in the Builder view of a plan of ${lines} lines, so the check can't see Run plan stay in view`);
  }

  const width = document.documentElement.clientWidth;
  const height = document.documentElement.clientHeight;
  const look = (where) => {
    const r = run.getBoundingClientRect();
    const box = `from ${round(r.left)}, ${round(r.top)} to ${round(r.right)}, ${round(r.bottom)} px`;
    if (r.left < -slack || r.top < -slack || r.right > width + slack || r.bottom > height + slack) {
      fail("#plan-editor-run", "out", `Run plan is out of the ${width} × ${height} px window ${where}: ${box}; its footer doesn't stay in view`);
      return;
    }
    const x = (r.left + r.right) / 2;
    const y = (r.top + r.bottom) / 2;
    const over = document.elementFromPoint(x, y);
    if (over && !run.contains(over)) fail("#plan-editor-run", "covered", `Run plan is under ${name(over)} ${where}, at ${round(x)}, ${round(y)} px`);
  };
  look("as the page shows it");
  for (const el of scrollers) {
    const kept = el.scrollTop;
    const range = el.scrollHeight - el.clientHeight;
    for (const [at, top] of [["top", 0], ["middle", range / 2], ["end", range]]) {
      el.scrollTo({ top, behavior: "instant" });
      look(`with ${name(el)} scrolled to its ${at}`);
    }
    el.scrollTo({ top: kept, behavior: "instant" });
  }
  return failures;
}
