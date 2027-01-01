// The repository Inbox settings dialog and Settings › Inbox's Assigned work (#2564), as the UX
// check walks them on the test agent: acme/app's Inbox settings (seed.mjs's inboxFiles, one Teams
// channel), and Assigned work with no handler made from it. The test agent has no Work IQ, so
// what Add to the stand-in would look up in Teams comes from a route of the check's own, in the
// shape POST /api/standin/channels answers; every other request goes to the agent.
//
// inboxRepoLayout is the dialog's own assertion, run in the page (page.evaluate) like checks.mjs,
// and self-contained (Playwright sends its source to the page).
import { expect } from "@playwright/test";

/** The window sizes the dialog is checked at: a laptop's and a phone's. */
export const INBOX_SETTINGS_SIZES = [
  { width: 1366, height: 768 },
  { width: 390, height: 844 },
];

/** The repository whose Inbox settings the check opens. */
export const APP = "github.com/acme/app";

/** Opens Settings › GitHub and the tracker, then acme/app's Inbox settings from its row. */
export async function openInboxSettings(page) {
  await page.evaluate(() => { location.hash = "#settings/github"; });
  await expect(page.locator("#settings-github-h")).toBeVisible();
  const open = page.locator(`#github [data-inbox-settings="${APP}"]`);
  await expect(open).toBeVisible();
  await open.click();
  await expect(page.locator("#inbox-repo-dialog")).toBeVisible();
  await expect(page.locator("#inbox-repo-on")).toBeFocused();
  await expect(page.locator("#inbox-repo-channels .inbox-channel")).toHaveCount(1);
}

/** Opens Settings › Inbox, once its handlers and Assigned work have loaded. */
export async function openInboxActions(page) {
  await page.evaluate(() => { location.hash = "#settings/inbox"; });
  await expect(page.locator("#settings-inbox-h")).toBeVisible();
  await expect(page.locator("#inbox-handlers .inbox-handler")).toHaveCount(2);
  await expect(page.locator("#inbox-assigned")).toBeVisible();
}

/** Answers Add to the stand-in as the agent does once Work IQ found the channel: the channel
 * with its IDs, added (not replacing one), in words. Returns the bodies it was sent. */
export async function routeStandinChannels(page) {
  const sent = [];
  await page.route((url) => url.pathname === "/api/standin/channels", (route) => {
    const body = route.request().postDataJSON();
    sent.push(body);
    const channel = { team: body.team, team_id: "19:team-platform", channel: body.channel, channel_id: "19:general@thread.tacv2" };
    return route.fulfill({
      json: {
        channel, replaced: false, take_messages_only: null,
        shown: `${body.team}/${body.channel}: team ${channel.team_id}, channel ${channel.channel_id}`,
      },
    });
  });
  return sent;
}

/** The failures of the Inbox settings dialog's layout under `root`: its fields scroll in their
 * body (contained), and its title and its footer's error and buttons stay in view, outside the
 * body, with the body scrolled to its top, its middle and its end; nothing in it runs sideways.
 * `root` may be another dialog built the same way, `#<name>-dialog` with `#<name>-body`, `-h`,
 * `-cancel` and `-save`, or instead of `-save` the buttons `-show` and `-send`, which show in turn
 * and go once it is done (approval-messages.mjs). */
export function inboxRepoLayout({ root = "#inbox-repo-dialog", slack = 1 } = {}) {
  const own = root.replace(/-dialog$/, "");
  const check = `${own.slice(1)}-layout`;
  const dialog = document.querySelector(root);
  if (!dialog) return [{ check, element: root, measurement: "isn't on the page" }];
  const failures = [];
  const fail = (element, measurement) => failures.push({ check, element, measurement });
  const round = (n) => Math.round(n * 10) / 10;
  const words = (text) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (el) => el.getClientRects().length > 0 && !el.closest("[hidden]");
  const name = (el) => `#${el.id} "${words(el.textContent).slice(0, 60)}"`;
  const body = dialog.querySelector(`${own}-body`);
  if (!body) return [{ check, element: `${root} ${own}-body`, measurement: "isn't on the page" }];

  const s = getComputedStyle(body);
  if (!/(auto|scroll)/.test(s.overflowY)) fail(`${own}-body`, `doesn't scroll: its overflow-y is ${s.overflowY}`);
  if (s.overscrollBehaviorY !== "contain") fail(`${own}-body`, `its overscroll-behavior is ${s.overscrollBehaviorY}, not contain`);
  const range = Math.max(0, body.scrollHeight - body.clientHeight);
  const part = (id) => dialog.querySelector(`${own}-${id}`);
  const always = part("save") ? ["h", "cancel", "save"] : ["h", "cancel"];
  const stay = [...always, "show", "send"].map(part).filter((el) => el && shown(el));
  const missing = always.filter((id) => !stay.includes(part(id)));
  if (missing.length) fail(root, `doesn't show ${missing.map((id) => `${own}-${id}`).join(", ")}`);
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

  const OWN_SCROLL = new Set(["input", "textarea", "select", "option"]);
  for (const el of [dialog, ...dialog.querySelectorAll("*")]) {
    if (OWN_SCROLL.has(el.localName) || !shown(el)) continue;
    const over = el.scrollWidth - el.clientWidth;
    if (over > slack && el.clientWidth > 1 && /(auto|scroll|hidden|clip)/.test(getComputedStyle(el).overflowX)) {
      fail(el.id ? `#${el.id}` : `${el.localName}.${[...el.classList].join(".")}`,
        `runs ${round(over)} px sideways past its ${round(el.clientWidth)} px width`);
    }
  }
  return failures;
}
