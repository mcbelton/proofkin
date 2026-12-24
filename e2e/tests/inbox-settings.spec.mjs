// The UX check of a repository's Inbox settings and Settings › Inbox's Assigned work (#2564), on
// the test agent, in the light and dark themes (the inbox-settings projects): the dialog's title
// and its Save and Cancel stay in view while only its fields scroll, at a laptop's window and a
// phone's; an area path that isn't one is refused as typed, under Area paths; a channel's Add to
// the stand-in says what it did; Assigned work says when no handler is made from it and opens Add
// a handler with it picked; and members no peer or squad matches are saved with a warning each.
// Each state is held to the UX check's measurements and to axe, as screens.spec.mjs holds a
// screen. Its projects run on agents of their own: the assigned-work settings these tests save
// would change what the screens' tests show. What would reach Teams comes from a route of the
// check's own (e2e/ux/inbox-settings.mjs).
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { holdToTheCheck } from "../ux/standin-setup.mjs";
import {
  APP, INBOX_SETTINGS_SIZES, inboxRepoLayout, openInboxActions, openInboxSettings, routeStandinChannels,
} from "../ux/inbox-settings.mjs";

/** Runs `walk` with a list for what the UX check finds on the way, then fails on any: the list
 * goes to the report as screens.spec.mjs's does, also when the walk stops early. */
async function heldToTheCheck(testInfo, walk) {
  const found = [];
  let walked = false;
  try {
    await walk(found);
    walked = true;
  } finally {
    if (walked || found.length) {
      await testInfo.attach("ux-failures", { body: JSON.stringify(found, null, 2), contentType: "application/json" });
    }
  }
  // holdToTheCheck keeps the known and report-only findings on the list's own keys: only its
  // failures are compared.
  expect([...found], `${found.length} UX failure(s)\n${describeFailures(found)}`).toEqual([]);
}

test("the paged Inbox shows my moves and Undo but holds another device's move under the pointer", async ({ signedIn: page }) => {
  const items = Array.from({ length: 122 }, (_, i) => ({
    id: `3670${String(i).padStart(4, "0")}`, headline: `Digest ${i}`, state: "ignored",
    revision: 1, asked_ms: 1_700_000_000_000 - i, stamp: "initial", item_count: 1,
  }));
  const [first, next, other] = items;
  const last = items[49];
  const counts = () => {
    const views = { ignored: 0, done: 0, archived: 0 };
    for (const r of items) views[r.state]++;
    return { views, counts: { ignored: views.ignored } };
  };
  let version = Date.now();
  await page.route((url) => url.pathname === "/api/inbox", (route) => {
    const listing = { collection: "inbox", version, on: true, total: items.length, ...counts() };
    const since = new URL(route.request().url()).searchParams.get("since");
    if (Number(since) === version) return route.fulfill({ status: 304 });
    return route.fulfill({ json: since === null
      ? { ...listing, full: true, items: items.slice(0, 50), next: last.id }
      : { ...listing, full: false, since: Number(since), added: [], removed: [],
        changed: items.filter((r) => Number(r.stamp) > Number(since)) } });
  });
  await page.route("**/api/inbox/requests/*", (route) => {
    const request = items.find((r) => r.id === route.request().url().split("/").at(-1));
    return route.fulfill({ json: { ...request, text: "Digest contents", places: [], refs: [], grades: [] } });
  });
  await page.route("**/api/inbox/counts", (route) => route.fulfill({ json: counts() }));
  await page.route("**/api/inbox/runs*", (route) => route.fulfill({ json: { runs: [] } }));
  await page.route("**/api/inbox/follows*", (route) => route.fulfill({ json: { follows: [] } }));
  await page.route("**/api/inbox/bulk", (route) => {
    const { ids, action } = route.request().postDataJSON();
    const request = ids[0] === first.id ? first : last;
    expect(ids).toEqual([request.id]);
    request.state = { done: "done", undone: "ignored", archive: "archived", unarchive: "ignored" }[action];
    request.done_by = request.state === "done" ? "boss" : null;
    request.done_at = request.state === "done" ? "2026-12-22T14:00:00Z" : null;
    request.stamp = String(++version);
    return route.fulfill({ json: { results: [{ id: request.id, ok: true }], undo_ms: 600_000 } });
  });
  await page.setViewportSize({ width: 1280, height: 1080 });
  await page.evaluate(() => { location.hash = "#inbox"; });
  await page.locator("#inbox-ignored-summary").click();
  const ignored = page.locator("#inbox-ignored-list .inbox-row-open");
  await expect(ignored).toHaveCount(50);
  await expect(page.locator("#inbox-ignored-summary")).toHaveText("Ignored (122)");
  const row = (id) => page.locator(`[data-request="${id}"] .inbox-row-open`);
  const inFold = (fold, id) => page.locator(`#inbox-${fold}-list [data-request="${id}"]`);
  const press = async (id, name) => {
    const pane = page.locator(`#inbox-${id}-reading`);
    // The detail read replaces the summary's buttons.
    await expect(pane.locator(".inbox-body")).toBeVisible();
    await pane.getByRole("button", { name, exact: true }).press("Enter");
  };
  // Focus outside first, so focus on the summary can't mask a broken pointer hold.
  await page.locator("#inbox-h").focus();
  await ignored.nth(4).hover({ position: { x: 20, y: 15 } });
  const hovered = page.locator("#inbox-rows:hover");
  await expect(hovered).toHaveCount(1);
  other.state = "archived";
  other.stamp = String(++version);
  await page.evaluate(() => loadInbox({ live: true }));
  await expect(inFold("ignored", other.id)).toBeVisible();
  await expect(page.locator("#inbox-archived-summary")).toBeHidden();
  // Operate the controls with Enter so the mouse stays over the list, even for Undo.
  for (const [action, fold, label] of [["Mark done", "done", "Done"], ["Archive", "archived", "Archived"]]) {
    await row(first.id).press("Enter");
    await expect(hovered).toHaveCount(1);
    await press(first.id, action);
    await expect(row(next.id)).toBeFocused();
    await expect(hovered).toHaveCount(1);
    await expect(inFold("ignored", first.id)).toHaveCount(0);
    await expect(inFold("ignored", other.id)).toBeVisible();
    await expect(ignored).toHaveCount(49);
    await expect(page.locator("#inbox-ignored-summary")).toHaveText("Ignored (121)");
    const summary = page.locator(`#inbox-${fold}-summary`);
    await expect(summary).toHaveText(`${label} (1)`);
    await summary.press("Enter");
    const moved = inFold(fold, first.id);
    await expect(moved).toBeVisible();
    await expect(hovered).toHaveCount(1);
    if (fold === "done") {
      await expect(moved.locator(".inbox-row-meta")).toContainText("Marked done by boss");
      await page.locator("#inbox-done-undo [data-undo]").press("Enter");
      await expect(row(first.id)).toBeFocused();
    } else {
      await expect(moved).toContainText("Archived");
      await row(first.id).press("Enter");
      await expect(hovered).toHaveCount(1);
      await press(first.id, "Unarchive");
      await expect(inFold("ignored", first.id).getByRole("button", { name: "Archive", exact: true })).toBeFocused();
    }
    await expect(ignored.first()).toHaveAttribute("data-row", first.id);
    await expect(ignored).toHaveCount(50);
    await expect(page.locator("#inbox-ignored-summary")).toHaveText("Ignored (122)");
    await expect(summary).toBeHidden();
    await expect(hovered).toHaveCount(1);
  }

  // Unarchive also has an inline Undo in the selection bar, outside the
  // rows. Only the pointer can keep the other archive waiting here.
  await press(first.id, "Archive");
  await expect(row(next.id)).toBeFocused();
  const archived = inFold("archived", first.id);
  await archived.locator(".inbox-pick").press("Space");
  await expect(hovered).toHaveCount(1);
  await page.locator("#inbox-bulk-unarchive").press("Enter");
  await expect(ignored.first()).toHaveAttribute("data-row", first.id);
  await expect(page.locator("#inbox-archived-summary")).toBeHidden();
  await expect(hovered).toHaveCount(1);
  await page.locator("#inbox-bulk-undo [data-undo]").press("Enter");
  await expect(archived.locator(".inbox-row-open")).toBeFocused();
  await expect(page.locator("#inbox-archived-summary")).toHaveText("Archived (1)");
  await expect(page.locator("#inbox-ignored-summary")).toHaveText("Ignored (121)");
  await expect(hovered).toHaveCount(1);

  // Focus alone holds the other device's move, even as the last row gives
  // focus to its destination summary and the pane's own Undo brings it back.
  await page.mouse.move(0, 0);
  await expect(hovered).toHaveCount(0);
  await row(last.id).press("Enter");
  await press(last.id, "Mark done");
  await expect(page.locator("#inbox-done-summary")).toBeFocused();
  await expect(inFold("ignored", other.id)).toBeVisible();
  await row(last.id).press("Enter");
  await press(last.id, "Undo");
  await expect(ignored.last()).toHaveAttribute("data-row", last.id);
  await expect(page.locator("#inbox-done-undo [data-undo]")).toHaveCount(0);
  await expect(inFold("ignored", other.id)).toBeVisible();
  await page.locator("#inbox-h").focus();
  await expect(ignored).toHaveCount(48);
  await expect(page.locator("#inbox-ignored-summary")).toHaveText("Ignored (120)");
  await expect(page.locator("#inbox-archived-summary")).toHaveText("Archived (2)");
  await expect(inFold("archived", other.id)).toBeVisible();
  await expect(archived).toBeVisible();
  await expect(inFold("ignored", last.id)).toBeVisible();
  await expect(page.locator("#inbox-done-summary")).toBeHidden();
});

test.describe("Inbox settings", () => {
  for (const size of INBOX_SETTINGS_SIZES) {
    test.describe(`${size.width} × ${size.height} px`, () => {
      test.use({ viewport: size });

      test("keeps its title, Save and Cancel in view while only its fields scroll", async ({ signedIn: page }, testInfo) => {
        await heldToTheCheck(testInfo, async (found) => {
          await openInboxSettings(page);
          const body = page.locator("#inbox-repo-body");
          const save = page.getByRole("button", { name: "Save changes", exact: true });
          for (const end of [false, true]) {
            await body.evaluate((el, bottom) => { el.scrollTop = bottom ? el.scrollHeight : 0; }, end);
            await expect(save).toBeInViewport({ ratio: 1 });
            await expect(page.getByRole("button", { name: "Cancel", exact: true })).toBeInViewport({ ratio: 1 });
            await expect(page.locator("#inbox-repo-h")).toBeInViewport();
          }
          await body.evaluate((el) => { el.scrollTop = 0; });
          await holdToTheCheck(page, testInfo, found, "Inbox settings", { root: "#inbox-repo-dialog", measure: inboxRepoLayout });
        });
      });
    });
  }

  test.describe("1366 × 768 px", () => {
    test.use({ viewport: INBOX_SETTINGS_SIZES[0] });

    test("refuses an area path that isn't one as typed, under Area paths", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        await openInboxSettings(page);
        await page.getByRole("radio", { name: "An Azure Boards project", exact: true }).check();
        await page.locator("#inbox-repo-organization").fill("acme");
        await page.locator("#inbox-repo-project").fill("Web");
        const areaPaths = page.locator("#inbox-repo-area-paths");
        await areaPaths.fill("Sign-in\\Team");
        await page.getByRole("button", { name: "Save changes", exact: true }).click();
        await expect(page.locator("#inbox-repo-error")).toHaveText(
          "“Sign-in\\Team” isn't an area path of the project Web: an area path starts with its project's name, like Web\\Team");
        await expect(areaPaths).toBeFocused();
        await expect(areaPaths).toHaveAttribute("aria-invalid", "true");
        await expect(page.locator("#inbox-repo-organization")).not.toHaveAttribute("aria-invalid", "true");
        await expect(areaPaths).toHaveValue("Sign-in\\Team");
        await expect(page.locator("#inbox-repo-dialog")).toBeVisible();
        await holdToTheCheck(page, testInfo, found, "Inbox settings, an area path refused", { root: "#inbox-repo-dialog", measure: inboxRepoLayout });
      });
    });

    test("adds a channel to the stand-in from its row and says what it did", async ({ signedIn: page }, testInfo) => {
      const sent = await routeStandinChannels(page);
      await heldToTheCheck(testInfo, async (found) => {
        await openInboxSettings(page);
        const row = page.locator("#inbox-repo-channels .inbox-channel-item").first();
        await row.getByRole("button", { name: "Add to the stand-in", exact: true }).click();
        await expect(row.locator('[role="status"]')).toHaveText(
          "The stand-in now watches it for @mentions of you: Platform/General: team 19:team-platform, channel 19:general@thread.tacv2.");
        expect(sent).toEqual([{ team: "Platform", channel: "General" }]);
        await expect(page.locator("#inbox-repo-channels-hint")).not.toContainText("proofkin standin channel add");
        await holdToTheCheck(page, testInfo, found, "Inbox settings, a channel added to the stand-in", { root: "#inbox-repo-dialog", measure: inboxRepoLayout });
        await page.getByRole("button", { name: "Cancel", exact: true }).click();
        await expect(page.locator("#inbox-repo-dialog")).toBeHidden();
      });
    });
  });
});

test.describe("Assigned work", () => {
  test.use({ viewport: INBOX_SETTINGS_SIZES[0] });

  test("says no handler is made from it and opens Add a handler with it picked", async ({ signedIn: page }, testInfo) => {
    await heldToTheCheck(testInfo, async (found) => {
      await openInboxActions(page);
      const none = page.locator("#inbox-assigned-none");
      await expect(none).toBeVisible();
      await expect(none).toContainText("No handler is made from these settings yet");
      await holdToTheCheck(page, testInfo, found, "Assigned work, no handler made from it", { root: "#inbox-assigned" });
      const add = page.getByRole("button", { name: "Add the assigned-work handler…", exact: true });
      await add.click();
      const dialog = page.locator("#inbox-handler-dialog");
      await expect(dialog).toBeVisible();
      await expect(page.locator("#inbox-handler-h")).toHaveText("Add a handler");
      await expect(page.locator("#inbox-handler-builtin")).toHaveValue("assigned-work");
      await expect(page.locator("#inbox-handler-builtin")).toBeFocused();
      await expect(page.locator("#inbox-handler-kind")).toHaveValue("work-item");
      await holdToTheCheck(page, testInfo, found, "Add a handler, the assigned-work handler picked", { root: "#inbox-handler-dialog" });
      await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      await expect(dialog).toBeHidden();
      await expect(add).toBeFocused();
    });
  });

  test("saves members no peer or squad matches, with a warning for each", async ({ signedIn: page }, testInfo) => {
    await heldToTheCheck(testInfo, async (found) => {
      await openInboxActions(page);
      await page.locator("#inbox-assigned-change").click();
      await expect(page.locator("#inbox-assigned-dialog")).toBeVisible();
      await page.locator("#inbox-assigned-members").fill(`${APP}: devbox-x, #nosuch`);
      await page.locator("#inbox-assigned-save").click();
      await expect(page.locator("#inbox-assigned-dialog")).toBeHidden();
      await expect(page.locator("#toasts .toast", { hasText: "Saved the assigned-work settings" }))
        .toHaveText("Saved the assigned-work settings, with 2 warnings under Assigned work");
      const warnings = page.locator("#inbox-assigned-warnings p");
      await expect(warnings).toHaveCount(2);
      await expect(warnings.filter({ hasText: `devbox-x, a member of ${APP}, matches no peer on your allowlist` })).toHaveCount(1);
      await expect(warnings.filter({ hasText: `#nosuch, a member of ${APP}, matches no squad of yours` })).toHaveCount(1);
      // The settings the agent keeps are the ones saved: the warnings don't stop the save.
      await expect(page.locator("#inbox-assigned-settings")).toContainText("devbox-x");
      await holdToTheCheck(page, testInfo, found, "Assigned work, members warned of", { root: "#inbox-assigned" });
    });
  });
});
