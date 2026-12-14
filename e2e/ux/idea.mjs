// New from an idea's screens (#2551): the dialog filled with long text, on its idea step and on
// its preview, at a laptop's window and a phone's. Its header (the title and where you are) and
// its footer (Cancel, Back and its one primary button) stay in view while only its body scrolls,
// and nothing in it, the Reviewers list included, runs sideways.
//
// The test agent's squads are only the built-in #any (seed.mjs), and the check's screens share
// it, so these screens open on a test agent of their own whose squads file has the long squad
// (fixtures.mjs, squadsAgent): the page's state and its live updates both list it, and no other
// screen sees it. Its members are builder-one and builder-two (connected coding peers,
// peers.json) and made-up names no peer has, offline.
//
// ideaLayout is the screens' own assertion, run in the page (page.evaluate) like checks.mjs, and
// self-contained (Playwright sends its source to the page).
import { expect } from "@playwright/test";

/** The window sizes the dialog is checked at: a laptop's and a phone's. */
export const IDEA_SIZES = [
  { width: 1280, height: 720 },
  { width: 390, height: 844 },
];

/** A squad of eight with long member names, as the owner's #devboxes was (#2551). */
export const LONG_SQUAD = {
  name: "devboxes",
  members: [
    { name: "builder-one", online: true },
    { name: "builder-two", online: true },
    ...["west-europe-build-01", "west-europe-build-02", "east-us-review-agent", "east-us-review-agent-ai",
      "north-europe-load-test", "north-europe-spare-box"].map((name) => ({ name: `devbox-${name}`, online: false })),
  ],
};

/** The idea, long in each of its fields. */
export const LONG_IDEA = {
  problem: "Volunteers who run the neighborhood tool library lose track of who borrowed which drill, ladder or "
    + "pressure washer, so items come back weeks late or never, members queue at the counter while someone "
    + "searches a paper ledger, and nobody can tell a new member whether the tile cutter they need is on a "
    + "shelf today. The library wants a small web app where members reserve a tool, pick it up with a code, "
    + "and get a reminder the day before it is due, with the ledger kept for the volunteers' monthly report.",
  users: "Members of every age, many on phones with small screens and some with screen readers; the eight "
    + "volunteers who staff the counter on weekday evenings and Saturday mornings, on the library's shared "
    + "laptop; and the treasurer, who exports the month's loans and late fees to a spreadsheet.",
  constraints: "It must run on the library's free hosting plan, keep members' addresses and phone numbers out "
    + "of any export, work without an account for browsing the catalog, meet WCAG 2.2 AA, and be ready for "
    + "the spring tool drive, when the catalog grows from about 300 items to more than 1,200.",
};

/** A lint check the folder doesn't have, long: its warning names the checks to pick instead. */
export const MISSING_CHECK = "lint-and-format-every-package";

/**
 * Opens New from an idea from Tasks (`openTasks`) with the long squad in its Reviewers list (on
 * the agent that has it), fills its fields with long text, and picks #any to review. With
 * `preview`, goes on to the preview of the stages; else, Reviewers and checks open, names a lint
 * check the folder lacks, so its warning shows.
 */
export async function openIdeaFilled(page, { openTasks, preview = false }) {
  // The squad as the agent tells it, its two builders connected, before the dialog lists it.
  const connected = LONG_SQUAD.members.filter((m) => m.online).length;
  await page.waitForFunction(({ name, connected }) =>
    state.squads?.find((q) => q.name === name)?.members.filter((m) => m.online).length === connected,
  { name: LONG_SQUAD.name, connected });
  await openTasks(page);
  await page.getByRole("button", { name: "New from an idea" }).click();
  const dialog = page.getByRole("dialog", { name: "New from an idea" });
  await expect(dialog).toBeVisible();
  await expect(page.locator("#idea-problem")).toBeFocused();
  await page.locator("#idea-problem").fill(LONG_IDEA.problem);
  await page.locator("#idea-users").fill(LONG_IDEA.users);
  await page.locator("#idea-constraints").fill(LONG_IDEA.constraints);
  await expect(page.locator("#idea-peer")).toHaveValue("builder-one");
  await expect(page.locator("#idea-folder")).toHaveValue("app");
  const more = page.locator("#idea-more");
  if ((await more.getAttribute("open")) === null) await more.locator("summary").click();
  const reviewers = page.locator("#idea-reviewers");
  // The long squad's label is short: its count of members, the names in its title.
  const long = reviewers.locator(`option[value="${LONG_SQUAD.name}"]`);
  await expect(long).toHaveText("#devboxes (8 members, 2 connected)");
  await expect(long).toHaveAttribute("title", LONG_SQUAD.members.map((m) => m.name).join(", "));
  await reviewers.selectOption("any");
  await expect(page.locator("#idea-reviewers-error")).toBeEmpty();
  // Test and Lint offer the folder's checks, then the built-in ones such as changed.
  const offered = page.locator("#idea-checks-list option");
  await expect(offered.first()).toHaveAttribute("value", "test");
  await expect(page.locator('#idea-checks-list option[value="changed"]')).toHaveCount(1);
  // The defaults the owner didn't choose aren't warned about.
  await expect(page.locator("#idea-checks-note")).toBeEmpty();
  if (!preview) {
    await page.locator("#idea-lint").fill(MISSING_CHECK);
    await page.locator("#idea-lint").press("Tab");
    await expect(page.locator("#idea-checks-note")).toContainText(`no check ${MISSING_CHECK}`);
    await expect(page.locator("#idea-checks-note")).toContainText("changed");
    // Shown from its top, as a person who opened it sees it.
    await page.locator("#idea-new-body").evaluate((body) => { body.scrollTop = 0; });
    return;
  }
  await page.getByRole("button", { name: "Next: preview the stages" }).click();
  await expect(page.locator("#idea-preview")).toBeVisible();
  await expect(page.locator("#idea-preview-h")).toBeFocused();
  await expect(page.locator("#idea-new-step-preview")).toHaveAttribute("aria-current", "step");
  await expect(page.locator("#idea-preview-stages > li").first()).toBeVisible();
  await expect(page.locator("#idea-preview-check")).not.toContainText("Checking the plan");
  await expect(dialog.getByRole("button", { name: "Start" })).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Back" })).toBeVisible();
}

/** The failures of New from an idea's layout under `root`: its body scrolls (contained), and its
 * title, where you are and its footer's buttons stay in view, outside the body, with the body
 * scrolled to its top, its middle and its end; nothing in it runs sideways; and the lists of its
 * selects fit the dialog when open, each option's label as wide as it is drawn. */
export function ideaLayout({ root = "#idea-new-dialog", slack = 1 } = {}) {
  const dialog = document.querySelector(root);
  if (!dialog) return [{ check: "idea-layout", element: root, measurement: "isn't on the page" }];
  const failures = [];
  const fail = (element, measurement) => failures.push({ check: "idea-layout", element, measurement });
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => el.getClientRects().length > 0 && !el.closest("[hidden]");
  const name = (el) => `#${el.id} "${words(el.textContent)}"`;
  const body = dialog.querySelector("#idea-new-body");
  if (!body) return [{ check: "idea-layout", element: `${root} #idea-new-body`, measurement: "isn't on the page" }];

  // ---------- the body scrolls, the header and footer stay ----------
  const s = getComputedStyle(body);
  if (!/(auto|scroll)/.test(s.overflowY)) fail("#idea-new-body", `doesn't scroll: its overflow-y is ${s.overflowY}`);
  if (s.overscrollBehaviorY !== "contain") fail("#idea-new-body", `its overscroll-behavior is ${s.overscrollBehaviorY}, not contain`);
  const range = body.scrollHeight - body.clientHeight;
  if (range <= slack) {
    fail("#idea-new-body", `has nothing to scroll (${body.scrollHeight} px in ${body.clientHeight} px), so the check can't see its header and footer stay`);
  }
  const stay = [dialog.querySelector("#idea-new-h"), dialog.querySelector("#idea-new-steps"),
    ...dialog.querySelectorAll("#idea-new-foot button")].filter((el) => el && shown(el));
  const width = document.documentElement.clientWidth;
  const height = window.innerHeight;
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
        fail(name(el), `out of view with the body scrolled to its ${at}: ${where}; the dialog shows ${round(view.left)}, ${round(view.top)} to ${round(view.right)}, ${round(view.bottom)} px of the ${width} × ${height} px window`);
      } else if (r.bottom > b.top + slack && r.top < b.bottom - slack) {
        fail(name(el), `scrolls with the body (scrolled to its ${at}): ${where}; the body runs from ${round(b.top)} to ${round(b.bottom)} px down`);
      }
    }
  }
  body.scrollTop = kept;

  // ---------- nothing runs sideways ----------
  // checks.mjs leaves out what a container lets you scroll to: here, scrolling sideways is the fault.
  const OWN_SCROLL = new Set(["input", "textarea", "select", "option"]);
  for (const el of [dialog, ...dialog.querySelectorAll("*")]) {
    if (OWN_SCROLL.has(el.localName) || !shown(el)) continue;
    const over = el.scrollWidth - el.clientWidth;
    if (over > slack && el.clientWidth > 1 && /(auto|scroll|hidden|clip)/.test(getComputedStyle(el).overflowX)) {
      fail(el.id ? `#${el.id}` : `${el.localName}.${[...el.classList].join(".")}`,
        `runs ${round(over)} px sideways past its ${round(el.clientWidth)} px width`);
    }
  }

  // ---------- each select's list fits the dialog when open ----------
  // An open list is as wide as its select, or as its widest option with the list's padding.
  const PADDING = 40;
  const d = dialog.getBoundingClientRect();
  const right = Math.min(d.right - dialog.clientLeft, width);
  const canvas = document.createElement("canvas").getContext("2d");
  for (const select of dialog.querySelectorAll("select")) {
    if (!shown(select)) continue;
    const r = select.getBoundingClientRect();
    const field = select.closest(".field") ?? select.parentElement;
    if (r.right > field.getBoundingClientRect().right + slack) {
      fail(`#${select.id}`, `is ${round(r.width)} px wide, past its field's right edge by ${round(r.right - field.getBoundingClientRect().right)} px`);
    }
    canvas.font = getComputedStyle(select).font;
    for (const option of select.options) {
      const wide = canvas.measureText(option.text).width + PADDING;
      if (r.left + Math.max(r.width, wide) > right + slack) {
        fail(`#${select.id} option "${words(option.text).slice(0, 60)}"`,
          `its open list, ${round(wide)} px wide from ${round(r.left)} px, runs ${round(r.left + wide - right)} px past the dialog's right edge at ${round(right)} px`);
      }
    }
  }
  return failures;
}
