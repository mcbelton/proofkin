// The UX check of Settings › Merging › Ask code owners for approval and of the Work IQ card's
// Check a channel… (#4783), on the test agent, in the light and dark themes (the
// approval-messages projects), at a laptop's window and a phone's: each state of the card and of a
// repository's row; the dialog, whose title, Cancel and Save changes stay in view while only its
// fields scroll; the confirmations before messages turn on or mention the whole channel, with the
// agent's warning about a channel people outside the organization can read; a refused save, which
// keeps what was typed; the whole way with the keyboard alone; and the check of a channel, which
// posts only once Post in the channel is pressed. Each state is held to the UX check's measurements and
// to axe, as screens.spec.mjs holds a screen. What would reach Teams or a mailbox comes from
// routes of the check's own (e2e/ux/approval-messages.mjs).
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { holdToTheCheck, tabTo } from "../ux/standin-setup.mjs";
import { inboxRepoLayout } from "../ux/inbox-settings.mjs";
import {
  APPROVAL_SIZES, CARD, CHANNEL_DIALOG, DIALOG, LIMITS, MARKUP, NOT_HERE, OUTSIDERS, PARTNERS, RELEASES, SHOP, WEB,
  approvalRow, openApprovalMessages, openWorkiqCard, readAgain, repository, routeApprovalMessages, routeChannelCheck,
} from "../ux/approval-messages.mjs";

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
  expect([...found], `${found.length} UX failure(s)\n${describeFailures(found)}`).toEqual([]);
}

const ON = { on: true, channel: RELEASES };

/** The states of a repository's row: its values, what limits it, and what the row says and
 * offers. */
const ROWS = [
  {
    name: "off", row: repository(WEB), says: ["Off: nothing is sent", "Messages: off", "Default: off"],
    buttons: ["Set up… messages of"],
  },
  {
    name: "on and sending", row: repository(WEB, { ...ON, mention_channel: true }),
    says: ["On, in Payments/Releases: 90 of the 100 Work IQ calls a day are left today", "Set for this repository", "Mention the whole channel: on"],
    buttons: ["Reset Messages of", "Reset Channel of", "Reset Mention the whole channel of", "Edit… messages of", "Turn off messages of"],
  },
  {
    name: "on with no channel", row: repository(WEB, { on: true }), warns: true,
    says: ["On, but nothing is sent: no Teams channel is set"],
    buttons: ["Reset Messages of", "Set up… messages of", "Turn off messages of"],
  },
  {
    name: "on, the day's budget used up", row: repository(WEB, ON, [LIMITS.budget]), warns: true,
    says: ["On, but nothing is sent: the daily Work IQ budget of 100 calls is used up"],
    buttons: ["Reset Messages of", "Reset Channel of", "Edit… messages of", "Turn off messages of"],
  },
  {
    name: "on, its peer offline", row: repository(WEB, ON, [LIMITS.away, LIMITS.budget]), warns: true,
    says: ["these are offline and may have one: devbox", "Also limited by: the daily Work IQ budget"],
    buttons: ["Reset Messages of", "Reset Channel of", "Edit… messages of", "Turn off messages of"],
  },
  {
    name: "off, not connected", row: repository(WEB, { channel: RELEASES }, [LIMITS.gone]),
    says: ["Off: nothing is sent", "Limited by: it isn't connected on this machine or any peer's"],
    buttons: ["Reset Channel of", "Edit… messages of"],
  },
  {
    name: "a channel's name with markup", row: repository(WEB, { on: true, channel: { ...RELEASES, channel: MARKUP } }),
    says: [`Channel: Payments/${MARKUP}`],
    buttons: ["Reset Messages of", "Reset Channel of", "Edit… messages of", "Turn off messages of"],
  },
];

for (const size of APPROVAL_SIZES) {
  test.describe(`${size.width} × ${size.height} px`, () => {
    test.use({ viewport: size });

    test("the card says it loads, that it couldn't, that there is nothing and why it can't change", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalMessages(page, []);
        const card = page.locator(CARD);
        let loaded;
        fake.wait = new Promise((resolve) => { loaded = resolve; });
        fake.refusal = "approval-messages.json isn't valid JSON";
        await openApprovalMessages(page);
        await expect(page.locator("#approval-messages")).toHaveText("Loading…");
        await holdToTheCheck(page, testInfo, found, "Ask code owners, loading", { root: CARD });
        loaded();
        await expect(card.getByRole("alert")).toHaveText("Couldn't read these settings: approval-messages.json isn't valid JSON");
        await holdToTheCheck(page, testInfo, found, "Ask code owners, not read", { root: CARD });

        fake.refusal = null;
        await card.getByRole("button", { name: "Try again", exact: true }).click();
        await expect(page.locator("#approval-messages")).toHaveText("No repository yet: connect or link one under GitHub, on this page.");
        await expect(card.getByRole("alert")).toHaveCount(0);
        await holdToTheCheck(page, testInfo, found, "Ask code owners, no repository", { root: CARD });

        fake.list = { repos: [repository(WEB, ON), repository(SHOP)], can_change: false, why_not: NOT_HERE };
        await readAgain(page);
        await expect(page.locator("#approval-messages-why-not")).toHaveText(NOT_HERE);
        await expect(page.locator("#approval-messages li[data-repo]")).toHaveCount(2);
        await expect(page.locator("#approval-messages").getByRole("button")).toHaveCount(0);
        await holdToTheCheck(page, testInfo, found, "Ask code owners, read only", { root: CARD });

        // A read that fails later keeps the rows it had.
        fake.refusal = "approval-messages.json isn't valid JSON";
        await readAgain(page);
        await expect(card.getByRole("alert")).toBeVisible();
        await expect(page.locator("#approval-messages li[data-repo]")).toHaveCount(2);
      });
    });

    for (const { name, row, says, buttons, warns = false } of ROWS) {
      test(`a repository's row: ${name}`, async ({ signedIn: page }, testInfo) => {
        await heldToTheCheck(testInfo, async (found) => {
          await routeApprovalMessages(page, [row]);
          await openApprovalMessages(page);
          const shown = approvalRow(page, WEB);
          for (const text of says) await expect(shown).toContainText(text);
          await expect(shown.locator(".approval-state.warn-text")).toHaveCount(warns ? 1 : 0);
          await expect(shown.locator("img, b")).toHaveCount(0);
          await expect(shown.getByRole("button")).toHaveCount(buttons.length);
          for (const label of buttons) await expect(shown.getByRole("button", { name: `${label} ${WEB}`, exact: true })).toBeVisible();
          await holdToTheCheck(page, testInfo, found, `Ask code owners, ${name}`, { root: CARD });
        });
      });
    }

    test("Turn off and Reset apply at once, and a refusal shows in the row", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalMessages(page, [repository(WEB, ON)]);
        await openApprovalMessages(page);
        const row = approvalRow(page, WEB);
        fake.saveRefusal = { error: "the settings are locked by another change: try again" };
        await row.getByRole("button", { name: `Turn off messages of ${WEB}`, exact: true }).click();
        await expect(row.getByRole("alert")).toHaveText("the settings are locked by another change: try again");
        await expect(row.locator(".approval-state")).toContainText("On, in Payments/Releases");
        await holdToTheCheck(page, testInfo, found, "Ask code owners, a change refused", { root: CARD });

        fake.saveRefusal = null;
        await row.getByRole("button", { name: `Turn off messages of ${WEB}`, exact: true }).click();
        await expect(row.locator(".approval-state")).toHaveText("Off: nothing is sent");
        await expect(row.getByRole("alert")).toHaveCount(0);
        await expect(row).toContainText("Channel: Payments/Releases");
        await row.getByRole("button", { name: `Reset Channel of ${WEB}`, exact: true }).click();
        await expect(row).not.toContainText("Payments/Releases");
        await expect(row.getByRole("button", { name: `Set up… messages of ${WEB}`, exact: true })).toBeFocused();
        await row.getByRole("button", { name: `Reset Messages of ${WEB}`, exact: true }).click();
        await expect(row.locator('[data-origin-key="on"]')).toBeFocused();
        await expect(row.locator('[data-origin-key="on"]')).toContainText("Default: off");
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        expect(fake.saved).toEqual([
          { repo: WEB, on: false }, { repo: WEB, on: false }, { repo: WEB, channel: null }, { repo: WEB, on: null },
        ]);
      });
    });

    test("the dialog keeps its title and buttons in view, previews as text and keeps what was refused", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalMessages(page, [repository(WEB, ON)]);
        await openApprovalMessages(page);
        const edit = approvalRow(page, WEB).getByRole("button", { name: `Edit… messages of ${WEB}`, exact: true });
        await edit.click();
        const dialog = page.getByRole("dialog", { name: `Messages to the code owners of ${WEB}`, exact: true });
        await expect(dialog).toBeVisible();
        await expect(page.locator("#approval-messages-type-channel")).toHaveValue("Releases");
        const preview = page.locator("#approval-messages-preview");
        await expect(preview).toContainText("<b>Keeps the cart</b>");
        await expect(preview.locator("b")).toHaveCount(0);
        await expect(page.locator("#approval-messages-preview-note")).toContainText("In Payments/Releases. This is an example, and nothing was sent.");
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, typed", { root: DIALOG, measure: inboxRepoLayout });

        // The preview follows what is typed, before anything is saved.
        await page.locator("#approval-messages-type-channel").fill("General");
        await page.getByRole("checkbox", { name: "Mention the whole channel", exact: true }).check();
        await expect(preview).toContainText("@General");
        await expect(page.locator("#approval-messages-preview-note")).toContainText("In Payments/General.");
        await page.getByRole("checkbox", { name: "Mention the whole channel", exact: true }).uncheck();

        fake.saveRefusal = { error: "messages can't be on in Payments/General: the team Payments has no channel General", field: "channel" };
        await dialog.getByRole("button", { name: "Save changes", exact: true }).click();
        await expect(page.locator("#approval-messages-error")).toContainText("the team Payments has no channel General");
        await expect(page.locator("#approval-messages-type-channel")).toBeFocused();
        await expect(page.locator("#approval-messages-type-channel")).toHaveValue("General");
        await expect(page.locator("#approval-messages-type-channel")).toHaveAttribute("aria-invalid", "true");
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, a channel refused", { root: DIALOG, measure: inboxRepoLayout });

        // Cancel asks before what was typed is lost; the row keeps what is saved.
        await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
        await page.locator("#confirm-ok").click();
        await expect(dialog).toBeHidden();
        await expect(edit).toBeFocused();
        await expect(approvalRow(page, WEB)).toContainText("Channel: Payments/Releases");
      });
    });

    test("asks before it turns on or mentions the whole channel, warning first who else can read it", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalMessages(page, [repository(WEB)]);
        await openApprovalMessages(page);
        const row = approvalRow(page, WEB);
        const save = page.locator("#approval-messages-save");
        const confirm = page.locator("#confirm-dialog");
        await row.getByRole("button", { name: `Set up… messages of ${WEB}`, exact: true }).click();
        await page.locator("#approval-messages-team").selectOption({ label: "Payments" });
        await page.locator("#approval-messages-channel").selectOption({ label: "Partners" });
        await expect(page.locator("#approval-messages-preview-note")).toContainText("In Payments/Partners.");
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, chosen", { root: DIALOG, measure: inboxRepoLayout });
        await save.click();
        await expect(page.locator("#confirm-h")).toHaveText(`Turn on messages to the code owners of ${WEB}?`);
        await expect(page.locator("#confirm-body")).toContainText(`Pull requests in ${WEB} will post in Payments/Partners as Ada Example`);
        await expect(page.locator("#confirm-body")).toContainText(`Warning: ${OUTSIDERS}`);
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Turn on messages?", { root: "#confirm-dialog" });
        await page.locator("#confirm-cancel").click();
        await expect(confirm).toBeHidden();
        await expect(page.locator("#approval-messages-channel")).toHaveValue(PARTNERS.channel_id);
        expect(fake.saved).toEqual([]);
        await save.click();
        await page.getByRole("button", { name: "Turn on messages", exact: true }).click();
        await expect(page.locator(DIALOG)).toBeHidden();
        expect(fake.saved).toEqual([{ repo: WEB, on: true, channel: PARTNERS }]);
        await expect(row.locator(".approval-said")).toContainText(`Warning: ${OUTSIDERS}`);
        await expect(row.locator(".approval-said")).toContainText("Not known yet: Whether your tenant's Work IQ policy");
        await expect(page.locator("#toasts .toast", { hasText: `Saved the messages of ${WEB}, with a warning in its row` })).toBeVisible();
        await holdToTheCheck(page, testInfo, found, "Ask code owners, people outside can read it", { root: CARD });

        await row.getByRole("button", { name: `Edit… messages of ${WEB}`, exact: true }).click();
        await page.getByRole("checkbox", { name: "Mention the whole channel", exact: true }).check();
        await save.click();
        await expect(page.locator("#confirm-h")).toHaveText(`Mention the whole channel for ${WEB}?`);
        await expect(page.locator("#confirm-body")).toContainText("Teams can notify everyone in it");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Mention the whole channel?", { root: "#confirm-dialog" });
        await page.locator("#confirm-ok").click();
        await expect(row).toContainText("Mention the whole channel: on");
        expect(fake.saved.slice(1)).toEqual([{ repo: WEB, mention_channel: true }]);
      });
    });

    test("sets a repository up, tests it, turns it off and resets it with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalMessages(page, [repository(WEB), repository(SHOP)]);
        await openApprovalMessages(page);
        const row = approvalRow(page, SHOP);
        await tabTo(page, row.getByRole("button", { name: `Set up… messages of ${SHOP}`, exact: true }), { max: 10 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-messages-on")).toBeFocused();
        await expect(page.locator("#approval-messages-on")).toBeChecked();
        // The channel is chosen by typing the start of each name.
        await tabTo(page, page.locator("#approval-messages-team"), { max: 5 });
        await page.keyboard.type("P");
        await expect(page.locator("#approval-messages-team")).toHaveValue("t-payments");
        await tabTo(page, page.locator("#approval-messages-channel"), { max: 5 });
        await page.keyboard.type("R");
        await expect(page.locator("#approval-messages-channel")).toHaveValue(RELEASES.channel_id);
        await tabTo(page, page.locator("#approval-messages-mention"), { max: 5 });
        await page.keyboard.press("Space");
        await expect(page.locator("#approval-messages-preview")).toContainText("@Releases");

        await tabTo(page, page.getByRole("button", { name: "Send a test to me", exact: true }), { max: 5 });
        await page.keyboard.press("Enter");
        const said = page.locator("#approval-messages-test-said");
        await expect(said).toContainText("Sent to ada@contoso.com only");
        await expect(said).toBeInViewport();
        expect(fake.tests).toEqual([{ repo: SHOP, channel: RELEASES, mention_channel: true }]);
        expect(fake.saved).toEqual([]);
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, a test sent", { root: DIALOG, measure: inboxRepoLayout });

        await tabTo(page, page.locator("#approval-messages-save"), { max: 5 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await expect(page.locator("#confirm-body")).toContainText("Each message mentions the whole channel");
        await tabTo(page, page.locator("#confirm-ok"), { max: 3 });
        await page.keyboard.press("Enter");
        await expect(page.locator(DIALOG)).toBeHidden();
        await expect(row.getByRole("button", { name: `Edit… messages of ${SHOP}`, exact: true })).toBeFocused();
        await expect(row.locator(".approval-state")).toContainText("On, in Payments/Releases");

        await tabTo(page, row.getByRole("button", { name: `Turn off messages of ${SHOP}`, exact: true }), { max: 3 });
        await page.keyboard.press("Enter");
        await expect(row.locator(".approval-state")).toHaveText("Off: nothing is sent");
        await tabTo(page, row.getByRole("button", { name: `Reset Channel of ${SHOP}`, exact: true }), { back: true, max: 3 });
        await page.keyboard.press("Enter");
        await expect(row.getByRole("button", { name: `Set up… messages of ${SHOP}`, exact: true })).toBeFocused();
        expect(fake.saved).toEqual([
          { repo: SHOP, on: true, channel: RELEASES, mention_channel: true }, { repo: SHOP, on: false }, { repo: SHOP, channel: null },
        ]);
      });
    });

    test("the Work IQ card checks a channel with the keyboard, showing the message before it posts it", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const line = "Refused, so nothing was posted in Payments / Releases: the tenant's policy allows no changes. Proofkin doesn't try again.";
        const { sent, marker } = await routeChannelCheck(page, { result: "refused", line });
        await openWorkiqCard(page);
        const open = page.getByRole("button", { name: "Check a channel…", exact: true });
        await tabTo(page, open, { max: 200 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#workiq-channel-name")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Check a Teams channel", { root: CHANNEL_DIALOG });
        await page.keyboard.type("Payments/Releases");
        await page.keyboard.press("Enter");
        await expect(page.locator("#workiq-channel-shown-h")).toBeFocused();
        await expect(page.locator("#workiq-channel-where")).toContainText("In Payments/Releases, as ada@contoso.com, once.");
        await expect(page.locator("#workiq-channel-text")).toContainText(marker);
        await holdToTheCheck(page, testInfo, found, "Check a Teams channel, what it will post", { root: CHANNEL_DIALOG });
        expect(sent).toEqual({ shown: [{ channel: "Payments/Releases" }], posted: [] });

        await tabTo(page, page.getByRole("button", { name: "Post in the channel", exact: true }), { max: 5 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#workiq-channel-said")).toHaveText(line);
        await expect(page.locator("#workiq-channel-post")).toBeHidden();
        expect(sent.posted).toEqual([{ marker }]);
        await holdToTheCheck(page, testInfo, found, "Check a Teams channel, refused", { root: CHANNEL_DIALOG });
        const close = page.locator(CHANNEL_DIALOG).getByRole("button", { name: "Close", exact: true });
        await expect(close).toBeFocused();
      });
    });
  });
}
