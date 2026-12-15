// Friction by recoverability (#2672) and busy buttons (#2670), checked on the test agent in the
// light and dark themes (the recoverable projects), on agents of their own: these tests add and
// remove handlers the screens' tests would count. Each adds a handler of its own (ux/recoverable.mjs).
//
// Undo: a recoverable action (removing a handler, in the audit's tiers: ux/tiers.mjs) runs at
// once, with no confirm; an Undo shows on the card it left, never in a toast alone, and is said
// in a polite status; Undo brings it back; and once the window the agent answers ends, the Undo
// goes and the action is final. The agent's own refusal after its window is proved by the Rust
// tests of its restore paths, as the window lasts 10 minutes of the agent's own clock.
//
// Busy buttons: while its request runs, a button is aria-disabled, not disabled, says so, keeps
// the focus and ignores another click, Enter or Space; it is as it was after an error, the
// agent's words shown, and after success.
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { call, holdToTheCheck, tabTo } from "../ux/standin-setup.mjs";
import {
  ACTIONS_CARD, REFUSED, addHandler, countRequests, expectBusy, expectRestored, handlerKinds, holdRequests, openHandler,
  sent, signIn,
} from "../ux/recoverable.mjs";

test.use({ viewport: { width: 1440, height: 900 } });

/** Keeps a screenshot of what the page shows now, named `what`. */
async function shot(page, testInfo, what) {
  await testInfo.attach(what, { body: await page.screenshot(), contentType: "image/png" });
}

/** Removes handler `kind` from its card with the keyboard: Tab from its title to Remove, and
 * Enter. Expects it gone at once, with no confirm, sent once. */
async function removeHandler(page, card, kind) {
  await tabTo(page, card.getByRole("button", { name: "Remove", exact: true }), { max: 10 });
  await page.keyboard.press("Enter");
  await expect(card).toHaveCount(0);
  await expect(page.locator("#confirm-dialog")).toBeHidden();
  expect(await sent(page, `DELETE /api/inbox/actions/${kind}`), "Remove handler sent once").toBe(1);
}

test.describe("Undo (#2672)", () => {
  test("Remove handler runs at once, its Undo shows on the card and is said politely, and Undo brings it back", async ({ page, agent }, testInfo) => {
    const kind = "undo-brings-back";
    await addHandler(agent, kind);
    await countRequests(page);
    await signIn(page, agent);
    const card = await openHandler(page, kind);
    await removeHandler(page, card, kind);

    const actions = page.locator(ACTIONS_CARD);
    const undo = actions.getByRole("button", { name: "Undo", exact: true });
    await expect(undo).toHaveCount(1);
    await expect(undo).toBeVisible();
    const status = page.locator("#undo-status");
    await expect(status).toHaveAttribute("role", "status");
    await expect(status).toContainText(kind);
    await expect(status).toContainText("Undo");
    expect(await handlerKinds(agent)).not.toContain(kind);

    // The card with its Undo, held to the UX check and axe as a screen is.
    const found = [];
    await holdToTheCheck(page, testInfo, found, "Inbox actions, a removed handler's Undo", { root: ACTIONS_CARD });
    await testInfo.attach("ux-failures", { body: JSON.stringify(found, null, 2), contentType: "application/json" });
    expect([...found], `${found.length} UX failure(s)\n${describeFailures(found)}`).toEqual([]);

    await tabTo(page, undo, { max: 400 });
    await page.keyboard.press("Enter");
    await expect(page.locator(`#inbox-handlers [data-handler="${kind}"]`)).toBeVisible();
    await expect(undo).toHaveCount(0);
    await expect(status).toContainText("undone");
    expect(await sent(page, `POST /api/inbox/actions/${kind}/restore`), "Undo sent once").toBe(1);
    expect(await handlerKinds(agent)).toContain(kind);
    await shot(page, testInfo, "the handler brought back");
  });

  test("once its window ends, the Undo goes and the handler stays removed", async ({ page, agent }, testInfo) => {
    const kind = "undo-window-ends";
    const kept = "undo-window-kept";
    await addHandler(agent, kind);
    await addHandler(agent, kept);
    await countRequests(page);
    // The page's timers run on a clock the test moves on: the window passes at once.
    await page.clock.install();
    await signIn(page, agent);
    const card = await openHandler(page, kind);
    const removed = page.waitForResponse((r) => r.request().method() === "DELETE"
      && new URL(r.url()).pathname === `/api/inbox/actions/${kind}`);
    await removeHandler(page, card, kind);
    const { undo_ms: undoMs } = await (await removed).json();
    expect(undoMs, "the agent answers how long Remove handler can be undone").toBeGreaterThan(2000);

    const undo = page.locator(ACTIONS_CARD).getByRole("button", { name: "Undo", exact: true });
    await expect(undo).toBeVisible();
    await page.clock.fastForward(undoMs - 1000);
    await expect(undo).toBeVisible();
    await shot(page, testInfo, "a second before the window ends");
    await page.clock.fastForward(2000);
    await expect(undo).toHaveCount(0);
    await expect(page.locator(`#inbox-handlers [data-handler="${kind}"]`)).toHaveCount(0);
    expect(await sent(page, `POST /api/inbox/actions/${kind}/restore`), "nothing restored it").toBe(0);
    expect(await handlerKinds(agent)).not.toContain(kind);
    await shot(page, testInfo, "the window ended");

    // Opened again, the page offers no Undo and lists no such handler, once it lists the others.
    await page.reload();
    await expect(page.locator("#me-name")).toHaveText("boss");
    await page.evaluate(() => { location.hash = "#settings/inbox"; });
    await expect(page.locator(`#inbox-handlers [data-handler="${kept}"]`)).toBeVisible();
    await expect(page.locator(`#inbox-handlers [data-handler="${kind}"]`)).toHaveCount(0);
    await expect(page.locator(ACTIONS_CARD).getByRole("button", { name: "Undo", exact: true })).toHaveCount(0);
  });
});

test.describe("Busy buttons (#2670)", () => {
  test("Turn off keeps its focus and ignores repeat activation while it runs, and is restored after an error and after success", async ({ page, agent }, testInfo) => {
    const kind = "busy-turn-off";
    const request = `PUT /api/inbox/actions/${kind}`;
    await addHandler(agent, kind);
    await countRequests(page);
    await signIn(page, agent);
    const card = await openHandler(page, kind);
    const held = await holdRequests(page, "PUT", `/api/inbox/actions/${kind}`);
    const turnOff = card.getByRole("button", { name: /^Turn(ing)? off/ });
    await tabTo(page, turnOff, { max: 10 });

    // Refused: the button comes back, with the agent's words on the card.
    await page.keyboard.press("Enter");
    await expect.poll(() => held.length).toBe(1);
    await expectBusy(page, turnOff, { busyLabel: "Turning off…", request, times: 1 });
    await shot(page, testInfo, "Turn off busy");
    await held.shift().fulfill({ status: 409, json: { error: REFUSED } });
    await expectRestored(turnOff, "Turn off");
    await expect(page.locator(ACTIONS_CARD)).toContainText(REFUSED);
    await shot(page, testInfo, "Turn off refused");

    // Done: the button comes back as Turn on, with the focus.
    await page.keyboard.press("Enter");
    await expect.poll(() => held.length).toBe(1);
    await expectBusy(page, turnOff, { busyLabel: "Turning off…", request, times: 2 });
    await held.shift().continue();
    await expectRestored(card.getByRole("button", { name: "Turn on", exact: true }), "Turn on");
    await expect.poll(async () => (await call(agent, "GET", "/api/inbox/actions")).handlers.find((h) => h.kind === kind)?.on).toBe(false);
    await shot(page, testInfo, "Turn off done");
  });

  test("Undo keeps its focus while it runs, and stays to try again after the agent refuses", async ({ page, agent }, testInfo) => {
    const kind = "busy-undo";
    const request = `POST /api/inbox/actions/${kind}/restore`;
    await addHandler(agent, kind);
    await countRequests(page);
    await signIn(page, agent);
    const card = await openHandler(page, kind);
    await removeHandler(page, card, kind);
    const held = await holdRequests(page, "POST", `/api/inbox/actions/${kind}/restore`);
    const undo = page.locator(ACTIONS_CARD).getByRole("button", { name: /^Undo(ing…)?$/ });
    await tabTo(page, undo, { max: 400 });

    // Refused: the Undo stays, with the agent's words by it.
    await page.keyboard.press("Enter");
    await expect.poll(() => held.length).toBe(1);
    await expectBusy(page, undo, { busyLabel: "Undoing…", request, times: 1 });
    await shot(page, testInfo, "Undo busy");
    await held.shift().fulfill({ status: 409, json: { error: REFUSED } });
    await expectRestored(undo, "Undo");
    await expect(page.locator(ACTIONS_CARD)).toContainText(REFUSED);
    expect(await handlerKinds(agent)).not.toContain(kind);
    await shot(page, testInfo, "Undo refused");

    // Tried again: the handler is back, and the Undo gone.
    await page.keyboard.press("Enter");
    await expect.poll(() => held.length).toBe(1);
    await expectBusy(page, undo, { busyLabel: "Undoing…", request, times: 2 });
    await held.shift().continue();
    await expect(page.locator(`#inbox-handlers [data-handler="${kind}"]`)).toBeVisible();
    await expect(undo).toHaveCount(0);
    expect(await handlerKinds(agent)).toContain(kind);
  });
});
