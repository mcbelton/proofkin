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
