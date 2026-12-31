// A plan's card in Tasks whose row of steps is wider than the card (#4825), gone through with the
// browser's own Tab: it stops at each step in the order they run and at its Move…; each stop is
// scrolled into view, its focus ring clear of the card's edges and of what fades there;
// the lines of the step with the focus are out, the others behind; and Enter does what the stop
// says. The test never scrolls the card itself.
import { existsSync } from "node:fs";
import { chromium } from "@playwright/test";
import { CARD_PLAN, expect, serveCardPlan, test } from "../ux/fixtures.mjs";

// Windows workers without a Playwright browser download can use the installed Edge.
if (process.platform === "win32" && !existsSync(chromium.executablePath())) {
  test.use({ channel: "msedge" });
}
// One pane at a time: the card is wide enough for a row with lines, and not for all its columns.
test.use({ viewport: { width: 640, height: 900 } });

const ORDER = CARD_PLAN.listed.map(([step]) => step);

/** The steps on the other end of each step's own lines, by step. */
const JOINED = Object.fromEntries(CARD_PLAN.listed.map(([step, after]) => [
  step,
  ORDER.filter((other) => {
    const from = (words, name) => (words ?? "").replace("after ", "").split(/, | and /).includes(name);
    return from(after, other) || from(CARD_PLAN.listed.find(([name]) => name === other)[1], step);
  }).sort(),
]));

/** In the page: focuses what comes right before the card's first step in Tab's order. */
function focusBefore(graph) {
  const before = [...document.querySelectorAll("a[href], button, input, select, textarea, summary, [tabindex]")]
    .filter((node) => node.tabIndex >= 0 && !node.disabled && node.checkVisibility({ visibilityProperty: true })
      && node.compareDocumentPosition(graph) & Node.DOCUMENT_POSITION_FOLLOWING && !node.contains(graph));
  before.at(-1).focus();
}

/** In the page: what has the focus in the card's row `graph` (`stop`: "step" for its chip, "step
 * Move…" for the button that moves it), null once it has left it; `cut`, the sides where the row
 * or the window hides its focus ring; the chips that its step's own lines reach (`joined`), and
 * whether the others are drawn too (`others`). */
function focusedStop(graph) {
  const node = document.activeElement;
  if (!graph.contains(node)) return null;
  const step = node.closest("[data-step]").getAttribute("data-step");
  const { outlineStyle, outlineWidth, outlineOffset } = getComputedStyle(node);
  const ring = outlineStyle === "none" ? NaN : parseFloat(outlineWidth) + parseFloat(outlineOffset);
  const [box, row] = [node.getBoundingClientRect(), graph.getBoundingClientRect()];
  const fade = (more) => (graph.classList.contains(more) ? 24 : 0);
  const room = {
    left: box.left - ring - Math.max(0, row.left + fade("more-left")),
    right: Math.min(innerWidth, row.right - fade("more-right")) - box.right - ring,
    top: box.top - ring - Math.max(0, row.top),
    bottom: Math.min(innerHeight, row.bottom) - box.bottom - ring,
  };
  const reached = new Set();
  for (const path of graph.querySelectorAll("svg.plan-lines > .plan-line:not(.others)")) {
    const toPage = path.getScreenCTM();
    for (let at = 0, all = path.getTotalLength(); at <= all; at += 1) {
      const { x, y } = path.getPointAtLength(at).matrixTransform(toPage);
      for (const chip of graph.querySelectorAll(".step-chip")) {
        const { left, right, top, bottom } = chip.getBoundingClientRect();
        if (y > top && y < bottom && Math.min(Math.abs(x - left), Math.abs(x - right)) <= 1.5) {
          reached.add(chip.closest("[data-step]").getAttribute("data-step"));
        }
      }
    }
  }
  return {
    stop: node.matches(".chip-move") ? `${step} Move…` : step,
    cut: Object.entries(room).filter(([, px]) => !(px >= -0.5)).map(([side, px]) => `${side}: ${px} px`),
    joined: [...reached].filter((name) => name !== step).sort(),
    others: graph.querySelectorAll("svg.plan-lines > .plan-line.others").length > 0,
  };
}

test("Tab goes through a wide plan's steps, each in view with its own lines out, and to their actions", async ({ signedIn: page }, testInfo) => {
  await serveCardPlan(page);
  await page.locator("#tasks-pane-tab").click();
  const card = page.locator(`#plan-${CARD_PLAN.id}`);
  const graph = card.locator(".plan-graph");
  await expect(card.locator(".step-chip > .mono")).toHaveText(ORDER);
  await graph.scrollIntoViewIfNeeded();
  await expect(graph.locator("svg.plan-lines")).toBeAttached();
  // Away from the card, where it would bring out the lines of the step it is over.
  await page.mouse.move(0, 0);
  const { content, shown } = await graph.evaluate((node) => ({ content: node.scrollWidth, shown: node.clientWidth }));
  expect(content, "the row has more than the card shows").toBeGreaterThan(shown);

  const moved = await graph.locator(".chip-move").evaluateAll((all) =>
    all.map((node) => node.closest("[data-step]").getAttribute("data-step")));
  expect(moved.length, "some steps can be moved").toBeGreaterThan(0);
  const stops = ORDER.flatMap((step) => (moved.includes(step) ? [step, `${step} Move…`] : [step]));

  const scrolled = [];
  const goTo = async (key, stop) => {
    await page.keyboard.press(key);
    const joined = JOINED[stop.replace(" Move…", "")];
    // The card says where it fades once the browser has told it of the scroll.
    await expect.poll(() => graph.evaluate(focusedStop), { message: `${key} to ${stop}` })
      .toEqual({ stop, cut: [], joined, others: true });
    scrolled.push(await graph.evaluate((node) => node.scrollLeft));
  };
  await graph.evaluate(focusBefore);
  for (const stop of stops) await goTo("Tab", stop);
  await testInfo.attach("last-stop", { body: await page.screenshot(), contentType: "image/png" });
  expect(Math.max(...scrolled), "Tab scrolled the card").toBeGreaterThan(0);
  await page.keyboard.press("Tab");
  expect(await graph.evaluate(focusedStop), "Tab leaves the card after its last step").toBeNull();
  // And back to the first.
  for (const stop of [...stops].reverse()) await goTo("Shift+Tab", stop);
  expect(scrolled.at(-1), "the first step is at the row's start").toBe(0);

  // Enter on a step's Move… asks where to, and Escape gives the focus back.
  const last = moved.at(-1);
  for (const stop of stops.slice(1, stops.indexOf(`${last} Move…`) + 1)) await goTo("Tab", stop);
  await page.keyboard.press("Enter");
  await expect(page.locator("#move-dialog")).toBeVisible();
  await expect(page.locator("#move-h")).toHaveText(`Move step ${last} of plan ${CARD_PLAN.id}`);
  await page.keyboard.press("Escape");
  await expect(page.locator("#move-dialog")).toBeHidden();
  await expect(graph.locator(`[data-step="${last}"] .chip-move`)).toBeFocused();

  // Enter on a step's chip shows the step.
  await goTo("Shift+Tab", last);
  await page.keyboard.press("Enter");
  const task = CARD_PLAN.id * 100 + CARD_PLAN.steps.findIndex(([step]) => step === last);
  await expect(page.locator(`#tasks-pane [data-task="${task}"]`)).toBeFocused();
});
