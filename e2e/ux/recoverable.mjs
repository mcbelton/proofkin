// Friction by recoverability (#2672) and busy buttons (#2670), as the UX check walks them on the
// test agent's Settings › Inbox, where each test adds a handler of its own: removing it runs at
// once, with a timed Undo on the card it left (the core step's offerUndo); Turn off and Undo
// stay focusable while their requests run (busyButton). What the page sends is counted in the
// page as it calls fetch, so an activation that sends a second request is caught as it happens.
import { expect } from "@playwright/test";
import { call } from "./standin-setup.mjs";

/** Settings › Inbox's Inbox actions card, where each handler's card is, and its Undo once it is
 * removed. */
export const ACTIONS_CARD = 'section[aria-labelledby="inbox-actions-h"]';

/** What the agent says, through the check's own route, when it refuses a request. */
export const REFUSED = "The agent refused this for the UX check.";

/** Adds, through the agent's API, a handler of kind `kind` the test alone acts on: on, replying
 * only on the owner's sign-off, and named by no triage, so it never runs. */
export async function addHandler(agent, kind) {
  await call(agent, "POST", "/api/inbox/actions", {
    kind, about: `Someone asks about ${kind}, a request the UX check made up`,
    actions: { reply: { policy: "ask" } }, auto: "away",
  });
}

/** The kinds of the agent's handlers now. */
export async function handlerKinds(agent) {
  return (await call(agent, "GET", "/api/inbox/actions")).handlers.map((h) => h.kind);
}

/** Counts each request the page sends, as it calls fetch: "METHOD /path" in window.__sent. Call
 * it before the page opens. */
export async function countRequests(page) {
  await page.addInitScript(() => {
    const send = window.fetch.bind(window);
    window.__sent = [];
    window.fetch = (input, init = {}) => {
      const url = new URL(typeof input === "string" ? input : input.url, location.href);
      window.__sent.push(`${String(init.method ?? input.method ?? "GET").toUpperCase()} ${url.pathname}`);
      return send(input, init);
    };
  });
}

/** How many times the page has sent `request` ("METHOD /path"), once what the events before
 * have started is under way: two turns of its event loop, which a fake clock doesn't hold. */
export async function sent(page, request) {
  return page.evaluate(async (r) => {
    const turn = () => new Promise((done) => {
      const channel = new MessageChannel();
      channel.port1.onmessage = done;
      channel.port2.postMessage(0);
    });
    await turn();
    await turn();
    return window.__sent.filter((s) => s === r).length;
  }, request);
}

/** Holds the page's `method` requests to `path` until the test answers them: the list each is
 * put on, in order. Other requests to the path go to the agent. */
export async function holdRequests(page, method, path) {
  const held = [];
  await page.route((url) => url.pathname === path, (route) => {
    if (route.request().method() === method) held.push(route);
    else route.continue();
  });
  return held;
}

/** Opens `agent`'s page signed in. */
export async function signIn(page, agent) {
  await page.goto(agent.link);
  await expect(page.locator("#me-name")).toHaveText("boss");
}

/** Opens Settings › Inbox, and gives the focus to handler `kind`'s card's title, as a link to the
 * card does. Returns its card. */
export async function openHandler(page, kind) {
  await page.evaluate(() => { location.hash = "#settings/inbox"; });
  await expect(page.locator("#settings-inbox-h")).toBeVisible();
  const card = page.locator(`#inbox-handlers [data-handler="${kind}"]`);
  await expect(card).toBeVisible();
  await card.locator("h4").focus();
  return card;
}

/** Expects `button` busy (#2670) while its request `request` ("METHOD /path") is held, sent
 * `times` times so far: it says `busyLabel`, is aria-disabled and not disabled, and keeps the
 * focus; and a click, Enter and Space on it send nothing more and leave it so. */
export async function expectBusy(page, button, { busyLabel, request, times = 1 }) {
  await expect(button).toHaveText(busyLabel);
  await expect(button).toHaveAttribute("aria-disabled", "true");
  await expect(button).not.toHaveAttribute("disabled");
  await expect(button).toBeFocused();
  expect(await sent(page, request), `${request} sent as the button was pressed`).toBe(times);
  await page.keyboard.press("Enter");
  await page.keyboard.press("Space");
  // aria-disabled, unlike disabled, doesn't stop a click: the page must ignore it.
  await button.click({ force: true });
  expect(await sent(page, request), `${request} sent again by a click, Enter or Space on the busy button`).toBe(times);
  await expect(button).toHaveText(busyLabel);
  await expect(button).toHaveAttribute("aria-disabled", "true");
  await expect(button).toBeFocused();
}

/** Expects `button` as it was before it was busy: saying `label`, neither disabled nor
 * aria-disabled, with the focus. */
export async function expectRestored(button, label) {
  await expect(button).toHaveText(label);
  await expect(button).not.toHaveAttribute("aria-disabled", "true");
  await expect(button).toBeEnabled();
  await expect(button).toBeFocused();
}
