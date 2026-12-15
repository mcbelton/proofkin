// The Inbox handler dialog (#2564): its title, its one-line intro with How a handler works and
// its buttons stay in view while its sections scroll; a built-in picked fills What it covers; a
// field the dialog checks, or the agent refuses, says so under its own input. Nothing here adds a
// handler to the test agent: the dialog stops before sending, or the agent's answer is routed.
import { expect } from "@playwright/test";

const DIALOG = "#inbox-handler-dialog";

/** Opens Add a handler… from Settings › Inbox, as a person does. */
async function openAdd(page) {
  await page.evaluate(() => { location.hash = "#settings/inbox"; });
  await expect(page.locator("#settings-inbox-h")).toBeVisible();
  await expect(page.locator("#inbox-handlers .inbox-handler")).toHaveCount(2);
  await page.locator("#settings-inbox").getByRole("button", { name: "Add a handler…", exact: true }).click();
  await expect(page.locator(DIALOG)).toBeVisible();
  await expect(page.locator("#inbox-handler-how")).not.toHaveAttribute("open", "");
}

/** Add a handler… started from pull request reviews: What it covers comes filled with the
 * built-in's, and Most files left empty is said under it, with nothing sent. */
export async function openHandlerChecked(page) {
  const sent = [];
  // The legs of its Rule of Two (#2668), which the dialog asks for as it changes, change nothing.
  const watch = (request) => {
    const where = new URL(request.url()).pathname;
    if (request.method() !== "GET" && where.startsWith("/api/inbox/actions") && where !== "/api/inbox/actions/rule-of-two") sent.push(request.url());
  };
  page.on("request", watch);
  await openAdd(page);
  await page.locator("#inbox-handler-builtin").selectOption("pr-review");
  await expect(page.locator("#inbox-handler-kind")).toHaveValue("pr-review");
  await expect(page.locator("#inbox-handler-about")).not.toHaveValue("");
  await page.locator("#inbox-handler-max-files").fill("");
  await page.locator("#inbox-handler-save").click();
  await expect(page.locator("#inbox-handler-max-files-error")).toHaveText("Give Most files as a whole number from 1 to 300.");
  await expect(page.locator("#inbox-handler-max-files")).toBeFocused();
  await expect(page.locator("#inbox-handler-max-files")).toHaveAttribute("aria-invalid", "true");
  page.off("request", watch);
  expect(sent).toEqual([]);
}

/** A handler of the owner's own, which the agent refuses for its follows' looks a day: the
 * refusal shows under that input, as a sentence, and what was typed stays. */
export async function openHandlerRefused(page) {
  await page.route((url) => url.pathname === "/api/inbox/actions", (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    return route.fulfill({
      status: 400,
      contentType: "application/json",
      body: JSON.stringify({ error: "a handler's follows make 1 to 5000 looks a day, not 0", field: "budget.looks_per_day" }),
    });
  });
  await openAdd(page);
  await page.locator("#inbox-handler-kind").fill("release-question");
  await page.locator("#inbox-handler-about").fill("Questions about when a release ships");
  await page.locator("#inbox-handler-actions input.inbox-handler-take").first().check();
  await page.locator("#inbox-handler-save").click();
  await expect(page.locator("#inbox-handler-looks-error")).toHaveText("A handler's follows make 1 to 5000 looks a day, not 0.");
  await expect(page.locator("#inbox-handler-looks")).toBeFocused();
  await expect(page.locator("#inbox-handler-error")).toHaveText("");
  await expect(page.locator("#inbox-handler-kind")).toHaveValue("release-question");
  await expect(page.locator("#inbox-handler-save")).toHaveText("Add handler");
}

/** The failures of the handler dialog's layout under `root`: its body scrolls (contained), and
 * its title, intro, How a handler works and footer's buttons stay in view, outside the body, with
 * the body scrolled to its top, its middle and its end; and a field it marks invalid shows in the
 * body with its error. */
export function handlerLayout({ root = "#inbox-handler-dialog", slack = 1 } = {}) {
  const dialog = document.querySelector(root);
  if (!dialog?.open) return [{ check: "handler-layout", element: root, measurement: "isn't open" }];
  const failures = [];
  const fail = (element, measurement) => failures.push({ check: "handler-layout", element, measurement });
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => el.getClientRects().length > 0 && !el.closest("[hidden]");
  const name = (el) => `${el.id ? `#${el.id}` : el.localName} "${words(el.textContent).slice(0, 40)}"`;
  const body = dialog.querySelector("#inbox-handler-body");
  if (!body) return [{ check: "handler-layout", element: `${root} #inbox-handler-body`, measurement: "isn't on the page" }];
  const s = getComputedStyle(body);
  if (!/(auto|scroll)/.test(s.overflowY)) fail("#inbox-handler-body", `doesn't scroll: its overflow-y is ${s.overflowY}`);
  if (s.overscrollBehaviorY !== "contain") fail("#inbox-handler-body", `its overscroll-behavior is ${s.overscrollBehaviorY}, not contain`);
  const stay = [dialog.querySelector("#inbox-handler-h"), dialog.querySelector("#inbox-handler-intro"),
    dialog.querySelector("#inbox-handler-how > summary"), ...dialog.querySelectorAll(".inbox-handler-dialog-foot button")]
    .filter((el) => el && shown(el));
  if (stay.length < 4) fail(root, `shows ${stay.length} of its title, intro, How a handler works and buttons`);
  const width = document.documentElement.clientWidth;
  const height = window.innerHeight;
  const range = Math.max(0, body.scrollHeight - body.clientHeight);
  const kept = body.scrollTop;
  for (const [at, top] of [["top", 0], ["middle", range / 2], ["end", range]]) {
    body.scrollTop = top;
    const d = dialog.getBoundingClientRect();
    const b = body.getBoundingClientRect();
    const view = { left: Math.max(0, d.left), top: Math.max(0, d.top), right: Math.min(width, d.right), bottom: Math.min(height, d.bottom) };
    for (const el of stay) {
      const r = el.getBoundingClientRect();
      const where = `from ${round(r.left)}, ${round(r.top)} to ${round(r.right)}, ${round(r.bottom)} px`;
      if (r.left < view.left - slack || r.top < view.top - slack || r.right > view.right + slack || r.bottom > view.bottom + slack) {
        fail(name(el), `out of view with the body scrolled to its ${at}: ${where}; the dialog shows ${round(view.top)} to ${round(view.bottom)} px of the ${height} px window`);
      } else if (r.bottom > b.top + slack && r.top < b.bottom - slack) {
        fail(name(el), `scrolls with the body (scrolled to its ${at}): ${where}; the body runs from ${round(b.top)} to ${round(b.bottom)} px down`);
      }
    }
  }
  body.scrollTop = kept;
  // A field marked invalid and focused is in the body's view, its error too.
  const invalid = dialog.querySelector('[aria-invalid="true"]');
  if (invalid && document.activeElement === invalid) {
    const b = body.getBoundingClientRect();
    const error = dialog.querySelector(`#${invalid.id}-error`);
    for (const el of [invalid, error].filter((e) => e && shown(e))) {
      const r = el.getBoundingClientRect();
      if (r.top < b.top - slack || r.bottom > b.bottom + slack) {
        fail(name(el), `out of the body's view: it runs from ${round(r.top)} to ${round(r.bottom)} px, the body from ${round(b.top)} to ${round(b.bottom)} px`);
      }
    }
  }
  return failures;
}
