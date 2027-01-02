// The UX check of Settings › Merging › Ask code owners for approval and of the Work IQ card's
// Check a channel… (#4783), on the test agent, in the light and dark themes (the
// approval-messages projects), at a laptop's window and a phone's: each state of the card and of a
// repository's row; the dialog, whose title, Cancel and Save changes stay in view while only its
// fields scroll; the confirmations before messages turn on or mention the whole channel, with the
// agent's warning about a channel people outside the organization can read; a refused save, which
// keeps what was typed; the whole way with the keyboard alone; and the check of a channel, which
// posts only once Post in the channel is pressed. Where messages also go by mail, the row and the
// preview of Ask for approval… say so. The dialog's reminder, with its working hours, and who the
// code owners are: how many are confirmed, and the dialog that confirms and removes them, with the
// keyboard alone. And what the step's card says of a reminder, by state, with Don't remind. And, on a pull request step's card, the line that
// says what became of its message, by state, with Not this one. And Ask for approval…, from
// Settings and from that card's More… menu, with the keyboard alone: empty, loading, refused,
// nothing ready, the message, changed since, sending, sent, can't send, may have been sent, Send
// refused and none left to ask for. Each state is held to the UX check's measurements and to axe,
// as screens.spec.mjs holds a screen. What would reach Teams or a mailbox comes from routes of the
// check's own (e2e/ux/approval-messages.mjs).
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures } from "../ux/run.mjs";
import { holdToTheCheck, tabTo } from "../ux/standin-setup.mjs";
import { inboxRepoLayout } from "../ux/inbox-settings.mjs";
import {
  ANA, APPROVAL_SIZES, ASK_DIALOG, ASK_LINK, BEN, CARD, CHANNEL_DIALOG, DIALOG, LIMITS, MARKUP, NOT_HERE, OUTSIDERS, PARTNERS,
  PEOPLE_DIALOG, PULL, RELEASES, SHOP, STEP_CARD, TEAMS_LINK, WEB, approvalRow, askMail, askNothingReady, askPreview,
  mailedCard, openApprovalMessages, openApprovalStep, openWorkiqCard, pullCards, readAgain, readStepAgain, reminders,
  repository, routeApprovalAsk, routeApprovalMessages, routeChannelCheck,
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

/** Opens Ask for approval… from Settings and, with `link`, types it and shows its message: with
 * the keyboard alone. */
async function askFromSettings(page, link = ASK_LINK) {
  await routeApprovalMessages(page, [repository(WEB)]);
  await openApprovalMessages(page);
  await tabTo(page, page.locator("#approval-ask-open"), { max: 10 });
  await page.keyboard.press("Enter");
  await expect(page.locator("#approval-ask-links")).toBeFocused();
  if (!link) return;
  await page.keyboard.type(link);
  await askShow(page);
}

/** Presses Show the message, or Look again, from the links. */
async function askShow(page) {
  await tabTo(page, page.locator("#approval-ask-show"), { max: 6 });
  await page.keyboard.press("Enter");
}

/** Presses Send the message, from the preview's heading. */
async function askSend(page) {
  await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
  await tabTo(page, page.locator("#approval-ask-send"), { max: 12 });
  await page.keyboard.press("Enter");
}

/** How sending the message shown can end, without a new message to look at: what the dialog says,
 * and the button that has the focus. */
const ASK_ENDS = [
  { name: "sent", outcome: pullCards().sent, says: /^Sent: asked Ana Silva and Ben Okafor/, focus: "#approval-ask-cancel", link: true },
  { name: "can't send", outcome: { state: "cant-send", text: "Can't send: the tenant's policy allows no changes." }, says: /^Can't send: the tenant's policy/, focus: "#approval-ask-show", warns: true },
  { name: "may have been sent", outcome: pullCards().unsure, says: /^May have been sent: Work IQ gave no answer\./, focus: "#approval-ask-cancel", warns: true },
  { name: "no answer", outcome: null, says: /It isn't known whether the message was sent: look in Payments\/Releases before you ask again\.$/, focus: "#approval-ask-cancel", warns: true },
];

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
    name: "on, only by mail", row: repository(WEB, { on: true, mail: true }),
    says: ["On, by mail: 90 of the 100 Work IQ calls a day are left today", "Mail: on"],
    buttons: ["Reset Messages of", "Reset Mail of", "Edit… messages of", "Turn off messages of"],
  },
  {
    name: "on with a reminder", row: repository(WEB, { ...ON, remind: "1h", working_hours: "sun,mon 08:30-24:00 Asia/Jerusalem" }),
    says: ["Reminder: after 1 working hour", "Working hours: sun,mon 08:30-24:00 Asia/Jerusalem"],
    buttons: [
      "Reset Messages of", "Reset Channel of", "Reset Reminder of", "Reset Working hours of", "Edit… messages of", "Turn off messages of",
    ],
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

/** What a pull request step's card says of its message, by state: its text, and whether it offers
 * Not this one or a link to the message. */
const STEP_LINES = [
  { name: "waiting to send", card: "waiting", says: /^Waiting to send: it asks for approval in Payments\/Releases\. It goes out at .+ or later\./, button: true },
  { name: "being sent", card: "sending", says: /^The message is being sent\.$/ },
  { name: "sent", card: "sent", says: /^Sent: asked Ana Silva and Ben Okafor for approval in Payments\/<img src="x" onerror="alert\(1\)"> <b>Releases<\/b>\. \(.+\)/, link: true },
  { name: "can't send", card: "cantSend", says: /^Can't send: the approval message can't be written: for PR 7, who can approve it is missing: name someone else .+ CODEOWNERS\.$/ },
  { name: "may have been sent", card: "unsure", says: /^May have been sent: Work IQ gave no answer\. Look in Payments\/Releases before asking again: / },
  { name: "a worker that doesn't report", card: "unreported", says: /^Its worker runs an older release of Proofkin .* upgrade it\.$/ },
];

/** What the card says of the reminder a sent message has, by state. */
const REMINDER_LINES = [
  { name: "waiting", state: "waiting", says: /^Reminds them (today|tomorrow) at .+, unless the approval comes first\./, button: true },
  { name: "stopped", state: "off", says: /^No reminder follows: you stopped it\.$/ },
  { name: "being sent", state: "sending", says: /^The reminder is being sent\.$/ },
  { name: "sent", state: "sent", says: /^Sent: reminded Ana Silva of the approval in Payments\/<img .+\. \(.+\)/, link: true },
  { name: "can't send", state: "cantSend", says: /^Can't send the reminder: the daily Work IQ budget/ },
  { name: "may have been sent", state: "unsure", says: /^The reminder may have been sent: Work IQ gave no answer\./ },
];

/** Opens the dialog of `WEB`'s messages with the keyboard alone. */
async function editWithKeys(page) {
  await openApprovalMessages(page);
  await tabTo(page, approvalRow(page, WEB).getByRole("button", { name: `Edit… messages of ${WEB}`, exact: true }), { max: 12 });
  await page.keyboard.press("Enter");
  await expect(page.locator("#approval-messages-on")).toBeFocused();
}

/** Types `text` in place of what the field `id` has, reached with the keyboard. */
async function retype(page, id, text, { back = false, max = 16 } = {}) {
  await tabTo(page, page.locator(id), { back, max });
  await page.keyboard.press("ControlOrMeta+A");
  await page.keyboard.type(text);
}

for (const size of APPROVAL_SIZES) {
  test.describe(`${size.width} × ${size.height} px`, () => {
    test.use({ viewport: size });

    for (const { name, card, says, button = false, link = false } of STEP_LINES) {
      test(`a pull request step's card: ${name}`, async ({ signedIn: page }, testInfo) => {
        await heldToTheCheck(testInfo, async (found) => {
          await openApprovalStep(page, pullCards()[card]);
          const line = page.locator(`${STEP_CARD} .approval-line`);
          await expect(line).toHaveCount(1);
          await expect(line).toHaveText(says);
          await expect(line.locator("img, b")).toHaveCount(0);
          await expect(line.getByRole("button")).toHaveCount(button ? 1 : 0);
          await expect(line.getByRole("link")).toHaveCount(link ? 1 : 0);
          // What it offers is reached with the keyboard alone.
          if (button) await tabTo(page, line.getByRole("button", { name: `Not this one pull request #${PULL}`, exact: true }), { max: 200 });
          if (link) {
            await expect(line.getByRole("link")).toHaveAttribute("href", TEAMS_LINK);
            await tabTo(page, line.getByRole("link"), { max: 200 });
          }
          await holdToTheCheck(page, testInfo, found, `A step's message, ${name}`, { root: STEP_CARD });
        });
      });
    }

    test("a pull request step's card says nothing of messages while they are off", async ({ signedIn: page }) => {
      const read = page.waitForResponse((res) => new URL(res.url()).pathname === "/api/approval-messages/pull");
      await openApprovalStep(page, pullCards().none);
      await read;
      await expect(page.locator(`${STEP_CARD} .approval-card`)).toBeHidden();
      await expect(page.locator(`${STEP_CARD} .approval-line`)).toHaveCount(0);
    });

    test("Not this one asks first, shows a refusal and leaves the pull request out, with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await openApprovalStep(page, pullCards().waiting);
        const line = page.locator(`${STEP_CARD} p[data-focus^="approval:"]`);
        const button = line.getByRole("button");
        await tabTo(page, button, { max: 200 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-h")).toHaveText(`Send no message for pull request #${PULL}?`);
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Send no message?", { root: "#confirm-dialog" });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(button).toBeFocused();
        expect(fake.left).toEqual([]);

        const leaveOut = async () => {
          await page.keyboard.press("Enter");
          await expect(page.locator("#confirm-cancel")).toBeFocused();
          await tabTo(page, page.locator("#confirm-ok"), { max: 3 });
          await page.keyboard.press("Enter");
          await expect(page.locator("#confirm-dialog")).toBeHidden();
        };
        fake.refusal = NOT_HERE;
        await leaveOut();
        await expect(page.locator(`${STEP_CARD} .approval-card`).getByRole("alert")).toHaveText(NOT_HERE);
        await expect(button).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "A step's message, not left out", { root: STEP_CARD });

        fake.refusal = null;
        await leaveOut();
        await expect(line).toHaveText("Left out: no message asks for this approval.");
        await expect(line).toBeFocused();
        await expect(page.locator(`${STEP_CARD} .approval-card`).getByRole("alert")).toHaveCount(0);
        expect(fake.left).toEqual([{ repo: WEB, number: PULL }, { repo: WEB, number: PULL }]);
        await holdToTheCheck(page, testInfo, found, "A step's message, left out", { root: STEP_CARD });
      });
    });

    for (const { name, state, says, button = false, link = false } of REMINDER_LINES) {
      test(`a pull request step's card, its reminder: ${name}`, async ({ signedIn: page }, testInfo) => {
        await heldToTheCheck(testInfo, async (found) => {
          await openApprovalStep(page, { ...pullCards().sent, reminder: reminders()[state] });
          const line = page.locator(`${STEP_CARD} [data-reminder]`);
          await expect(line).toHaveCount(1);
          await expect(line).toHaveText(says);
          await expect(line.locator("img, b")).toHaveCount(0);
          await expect(line.getByRole("button")).toHaveCount(button ? 1 : 0);
          await expect(line.getByRole("link")).toHaveCount(link ? 1 : 0);
          if (link) await tabTo(page, line.getByRole("link", { name: /^Open in Teams: the reminder/ }), { max: 200 });
          await holdToTheCheck(page, testInfo, found, `A step's reminder, ${name}`, { root: STEP_CARD });
        });
      });
    }

    test("a pull request step's card names who got no mail for having no address", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        await openApprovalStep(page, mailedCard("sent"));
        const mail = page.locator(`${STEP_CARD} p[data-focus^="approval-mail:"]`);
        await expect(mail).toContainText(`Not mailed: ${MARKUP} (${BEN.why_not}).`);
        await expect(page.locator(`${STEP_CARD} p[data-focus^="approval-mail-reminder:"]`)).toContainText("Sent: reminded Ana Silva of the approval by mail.");
        await expect(page.locator(`${STEP_CARD} .approval-card`).locator("img, b")).toHaveCount(0);
        await holdToTheCheck(page, testInfo, found, "A step's mail, with one person left out", { root: STEP_CARD });
      });
    });

    test("Don't remind asks first, shows a refusal and stops both reminders, with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await openApprovalStep(page, mailedCard("waiting"));
        const card = page.locator(`${STEP_CARD} .approval-card`);
        const lines = card.locator("[data-reminder]");
        await expect(lines).toHaveText([/^Reminds them (today|tomorrow) at /, /^Reminds them by mail (today|tomorrow) at /]);
        const button = card.getByRole("button", { name: `Don't remind for pull request #${PULL}`, exact: true });
        await expect(button).toHaveCount(1);
        await tabTo(page, button, { max: 200 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-h")).toHaveText(`Send no reminder for pull request #${PULL}?`);
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Send no reminder?", { root: "#confirm-dialog" });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(button).toBeFocused();
        expect(fake.stopped).toEqual([]);

        const stop = async () => {
          await page.keyboard.press("Enter");
          await expect(page.locator("#confirm-cancel")).toBeFocused();
          await tabTo(page, page.locator("#confirm-ok"), { max: 3 });
          await page.keyboard.press("Enter");
          await expect(page.locator("#confirm-dialog")).toBeHidden();
        };
        fake.refusal = NOT_HERE;
        await stop();
        await expect(card.getByRole("alert")).toHaveText(NOT_HERE);
        await expect(button).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "A step's reminder, not stopped", { root: STEP_CARD });

        fake.refusal = null;
        await stop();
        await expect(lines).toHaveText(["No reminder follows: you stopped it.", "No reminder follows: you stopped it."]);
        await expect(lines.first()).toBeFocused();
        await expect(button).toHaveCount(0);
        await expect(card.getByRole("alert")).toHaveCount(0);
        expect(fake.stopped).toEqual([{ repo: WEB, number: PULL }, { repo: WEB, number: PULL }]);
        expect(fake.left).toEqual([]);
      });
    });

    test("a pull request step's card follows its message without a reload", async ({ signedIn: page }) => {
      const fake = await openApprovalStep(page, pullCards().waiting);
      const line = page.locator(`${STEP_CARD} .approval-line`);
      await expect(line).toContainText("Waiting to send");
      fake.card = pullCards().sent;
      await readStepAgain(page);
      await expect(line).toContainText("Sent: asked Ana Silva and Ben Okafor");
      await expect(line.getByRole("button")).toHaveCount(0);
    });

    test("a repository's row says when its last message was sent, or why it can't send", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const { sent, cantSend } = pullCards();
        const pulls = [{ number: PULL, url: `https://${WEB}/pull/${PULL}` }];
        const messages = [{ ...cantSend, at_ms: Date.now(), pulls }, { ...sent, pulls }];
        const fake = await routeApprovalMessages(page, [{ ...repository(WEB, ON), messages }]);
        await openApprovalMessages(page);
        const last = approvalRow(page, WEB).locator(".approval-last");
        await expect(last.locator("p")).toHaveText(/^Last messages · last sent .+/);
        await expect(last.getByRole("listitem").first()).toContainText(cantSend.text);
        await expect(last.getByRole("listitem").last()).toContainText(sent.text);
        await expect(last.locator("img, b")).toHaveCount(0);
        await tabTo(page, last.getByRole("link", { name: /^Open in Teams/ }), { max: 20 });
        await holdToTheCheck(page, testInfo, found, "Ask code owners, its last messages", { root: CARD });

        fake.list = { ...fake.list, repos: [{ ...repository(WEB, ON), messages: messages.slice(0, 1) }] };
        await readAgain(page);
        await expect(last.locator("p")).toHaveText("Last messages");
        await expect(last.getByRole("listitem")).toContainText(cantSend.text);
      });
    });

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
        await expect(page.locator("#approval-ask-open")).toBeHidden();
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

        // Between them are the mail, the people and the reminder, whose fields are hidden while off.
        await tabTo(page, page.getByRole("button", { name: "Send a test to me", exact: true }), { max: 8 });
        await page.keyboard.press("Enter");
        const said = page.locator("#approval-messages-test-said");
        await expect(said).toContainText("Sent to ada@contoso.com only");
        await expect(said).toBeInViewport();
        expect(fake.tests).toEqual([{ repo: SHOP, channel: RELEASES, mention_channel: true, mail: false }]);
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

    test("mail is turned on for a repository that posts in Teams only once its recipients are agreed to, with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalMessages(page, [repository(WEB, ON)]);
        await editWithKeys(page);
        const state = approvalRow(page, WEB).locator(".approval-state");
        const mail = page.locator("#approval-messages-mail");
        const save = page.locator("#approval-messages-save");
        await expect(mail).not.toBeChecked();
        await tabTo(page, mail, { max: 8 });
        await page.keyboard.press("Space");
        await expect(mail).toBeChecked();

        await tabTo(page, save, { max: 12 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-h")).toHaveText(`Mail the code owners of ${WEB} too?`);
        await expect(page.locator("#confirm-body")).toContainText(`Pull requests in ${WEB} will send mail as Ada Example`);
        await expect(page.locator("#confirm-body")).toContainText("It goes only to those who can approve them and whose address you confirmed: at most 5 for each pull request");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Mail the code owners too?", { root: "#confirm-dialog" });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        expect(fake.saved).toEqual([]);
        await expect(state).toContainText("On, in Payments/Releases");
        await expect(state).not.toContainText("by mail");

        await tabTo(page, save, { max: 20 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await tabTo(page, page.locator("#confirm-ok"), { max: 3 });
        await page.keyboard.press("Enter");
        await expect(page.locator(DIALOG)).toBeHidden();
        expect(fake.saved).toEqual([{ repo: WEB, mail: true }]);
        await expect(state).toContainText("On, in Payments/Releases and by mail");
      });
    });

    test("a reminder is turned on with its hours, and a wrong or refused value is said at its field, with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const layout = { root: DIALOG, measure: inboxRepoLayout };
        const fake = await routeApprovalMessages(page, [repository(WEB, ON)]);
        await editWithKeys(page);
        const fields = page.locator("#approval-messages-remind-fields");
        const save = page.locator("#approval-messages-save");
        await expect(fields).toBeHidden();
        await tabTo(page, page.locator("#approval-messages-remind"), { max: 12 });
        await page.keyboard.press("Space");
        await expect(fields).toBeVisible();
        await expect(page.locator("#approval-messages-remind-after")).toHaveValue("8");
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, a reminder", layout);

        await retype(page, "#approval-messages-remind-after", "41");
        await tabTo(page, save, { max: 20 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-messages-remind-after")).toBeFocused();
        await expect(page.locator('[data-problem-for="approval-messages-remind-after"]')).toContainText("give a whole number from 1 to 40");
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, a wrong reminder", layout);
        expect(fake.saved).toEqual([]);

        fake.saveRefusal = { error: "this machine knows no time zone “Mars/Base”: give its IANA name, such as Europe/Berlin", field: "working_hours" };
        await retype(page, "#approval-messages-remind-after", "4");
        await retype(page, "#approval-messages-zone", "Mars/Base");
        await tabTo(page, save, { max: 5 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-messages-error")).toHaveText(fake.saveRefusal.error);
        const zone = page.locator("#approval-messages-zone");
        await expect(zone).toBeFocused();
        await expect(zone).toHaveValue("Mars/Base");
        await expect(zone).toHaveAttribute("aria-invalid", "true");
        await holdToTheCheck(page, testInfo, found, "Messages to the code owners, a time zone refused", layout);

        fake.saveRefusal = null;
        await retype(page, "#approval-messages-zone", "Europe/Berlin");
        await page.keyboard.press("Enter");
        await expect(page.locator(DIALOG)).toBeHidden();
        const row = approvalRow(page, WEB);
        await expect(row).toContainText("Reminder: after 4 working hours");
        await expect(row).toContainText("Working hours: mon,tue,wed,thu,fri 09:00-17:00 Europe/Berlin");
        await tabTo(page, row.getByRole("button", { name: `Reset Working hours of ${WEB}`, exact: true }), { back: true, max: 6 });
        await page.keyboard.press("Enter");
        await expect(row.locator('[data-origin-key="working_hours"]')).toBeFocused();
        await expect(row).toContainText("09:00-17:00, in the boss's time zone");
        const hours = "mon,tue,wed,thu,fri 09:00-17:00";
        expect(fake.saved).toEqual([
          { repo: WEB, remind: "4h", working_hours: `${hours} Mars/Base` }, { repo: WEB, remind: "4h", working_hours: `${hours} Europe/Berlin` },
          { repo: WEB, working_hours: null },
        ]);
      });
    });

    test("the dialog says how many code owners are confirmed, that it looks, and why it can't", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const layout = { root: DIALOG, measure: inboxRepoLayout };
        const { people } = await routeApprovalMessages(page, [repository(WEB, ON)]);
        let looked;
        people.wait = new Promise((resolve) => { looked = resolve; });
        people.refusal = "the people file isn't valid JSON";
        await editWithKeys(page);
        const said = page.locator("#approval-messages-people-said");
        await expect(said).toHaveText("Looking up its code owners…");
        await holdToTheCheck(page, testInfo, found, "Its code owners, loading", layout);
        looked();
        await expect(said).toContainText("Couldn't look up its code owners: the people file isn't valid JSON");
        await holdToTheCheck(page, testInfo, found, "Its code owners, not read", layout);

        people.refusal = null;
        await tabTo(page, said.getByRole("button", { name: "Try again", exact: true }), { max: 12 });
        await page.keyboard.press("Enter");
        await expect(said).toHaveText("CODEOWNERS: 2 confirmed, 1 of them without an address, 1 not confirmed.");
        await expect(page.locator("#approval-messages-people")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Its code owners, counted", layout);

        // No CODEOWNERS and no one confirmed: a person can still be, by their login.
        Object.assign(people, { unread: "its default branch has none", known: [] });
        await page.keyboard.press("Escape");
        await expect(page.locator(DIALOG)).toBeHidden();
        await page.keyboard.press("Enter");
        await expect(said).toHaveText(`The CODEOWNERS of ${WEB} couldn't be read: its default branch has none. You can still confirm people by their login.`);
        await holdToTheCheck(page, testInfo, found, "Its code owners, no CODEOWNERS", layout);
        await tabTo(page, page.locator("#approval-messages-people"), { max: 12 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-person-login")).toBeFocused();
        await expect(page.locator("#approval-people-list")).toContainText("No one is confirmed on github.com yet.");
        await holdToTheCheck(page, testInfo, found, "Who the code owners are, no one yet", { root: PEOPLE_DIALOG, measure: inboxRepoLayout });
      });
    });

    test("a code owner is confirmed and removed only after the owner is asked, with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const layout = { root: PEOPLE_DIALOG, measure: inboxRepoLayout };
        const fake = await routeApprovalMessages(page, [repository(WEB, ON)]);
        const { people } = fake;
        await editWithKeys(page);
        await expect(page.locator("#approval-messages-people-said")).toContainText("2 confirmed");
        await tabTo(page, page.locator("#approval-messages-people"), { max: 12 });
        await page.keyboard.press("Enter");
        const list = page.locator("#approval-people-list");
        const act = (key) => list.locator(`[data-person="${key}"]`);
        await expect(act("confirm:cy")).toBeFocused();
        for (const text of [`ana: ${ANA.name}, ${ANA.address}`, `ben: ${MARKUP}, no address`, "looked up: @acme/core."]) {
          await expect(list).toContainText(text);
        }
        await expect(list.locator("img, b")).toHaveCount(0);
        await holdToTheCheck(page, testInfo, found, "Who the code owners are", layout);

        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-person-name")).toBeFocused();
        await expect(page.locator("#approval-person-login")).toHaveValue("cy");
        await page.keyboard.type("Cy Young");
        people.saveRefusal = { error: "cy@other.example isn't the address of a member of your Work IQ account's organization (a guest isn't one), so nothing was changed", field: "address" };
        await retype(page, "#approval-person-address", "cy@other.example", { max: 2 });
        await tabTo(page, page.locator("#approval-people-save"), { max: 3 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-people-error")).toHaveText(people.saveRefusal.error);
        await expect(page.locator("#approval-person-address")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Who the code owners are, an address refused", layout);

        // Another person asks before what is typed is lost.
        await tabTo(page, act("edit:ana"), { back: true, max: 10 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-h")).toHaveText("Discard what you typed about this person?");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(page.locator("#approval-person-name")).toHaveValue("Cy Young");

        people.saveRefusal = null;
        await retype(page, "#approval-person-address", "cy@contoso.com", { max: 10 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-h")).toHaveText("Is cy Cy Young?");
        await expect(page.locator("#confirm-body")).toContainText("cy on github.com is Cy Young, with the address cy@contoso.com");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        expect(people.saved).toEqual([]);
        await holdToTheCheck(page, testInfo, found, "Is this who they are?", { root: "#confirm-dialog" });
        await tabTo(page, page.locator("#confirm-ok"), { max: 3 });
        await page.keyboard.press("Enter");
        await expect(act("edit:cy")).toBeFocused();
        await expect(act("confirm:cy")).toHaveCount(0);
        expect(people.saved).toEqual([{ host: "github.com", login: "cy", name: "Cy Young", address: "cy@contoso.com" }]);

        await tabTo(page, act("remove:cy"), { max: 2 });
        await page.keyboard.press("Enter");
        await expect(page.locator("#confirm-h")).toHaveText("Remove cy?");
        await expect(page.locator("#confirm-cancel")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Remove a person?", { root: "#confirm-dialog" });
        expect(people.removed).toEqual([]);
        await tabTo(page, page.locator("#confirm-ok"), { max: 3 });
        await page.keyboard.press("Enter");
        await expect(act("edit:cy")).toHaveCount(0);
        await expect(act("confirm:cy")).toHaveCount(1);
        await expect(page.locator("#approval-person-login")).toBeFocused();
        expect(people.removed).toEqual(["cy"]);

        await page.keyboard.press("Escape");
        await expect(page.locator(PEOPLE_DIALOG)).toBeHidden();
        await expect(page.locator("#approval-messages-people")).toBeFocused();
        expect(fake.saved).toEqual([]);
      });
    });

    test("Ask for approval… is empty at first, says that it looks, and keeps the links it refuses", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalAsk(page);
        const layout = { root: ASK_DIALOG, measure: inboxRepoLayout };
        await askFromSettings(page, "");
        await holdToTheCheck(page, testInfo, found, "Ask for approval, empty", layout);
        await askShow(page);
        await expect(page.locator("#approval-ask-links-problem")).toHaveText("Pull requests: give the link of an open pull request");
        await expect(page.locator("#approval-ask-links")).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "Ask for approval, no link", layout);
        expect(fake.asked).toEqual([]);

        let looked;
        fake.wait = new Promise((resolve) => { looked = resolve; });
        fake.refusal = { error: "“nonsense” isn't a pull request's link: give its page's address", field: "links" };
        await page.keyboard.type("nonsense");
        await askShow(page);
        await expect(page.locator("#approval-ask-show")).toHaveText("Looking…");
        await expect(page.locator("#approval-ask-said")).toHaveText("Looking at the pull requests. Nothing is sent.");
        await holdToTheCheck(page, testInfo, found, "Ask for approval, loading", layout);
        looked();
        await expect(page.locator("#approval-ask-error")).toHaveText(fake.refusal.error);
        await expect(page.locator("#approval-ask-links")).toBeFocused();
        await expect(page.locator("#approval-ask-links")).toHaveValue("nonsense");
        await holdToTheCheck(page, testInfo, found, "Ask for approval, refused", layout);
      });
    });

    test("Ask for approval… says why nothing is ready, and offers no Send", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        await routeApprovalAsk(page, askNothingReady());
        await askFromSettings(page);
        await expect(page.locator("#approval-ask-shown-h")).toHaveText("Nothing to send yet");
        await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
        await expect(page.locator("#approval-ask-parts")).toContainText("the required check build <b>failed</b>");
        await expect(page.locator("#approval-ask-send")).toBeHidden();
        await expect(page.locator("#approval-ask-show")).toHaveText("Look again");
        await holdToTheCheck(page, testInfo, found, "Ask for approval, nothing ready", { root: ASK_DIALOG, measure: inboxRepoLayout });
      });
    });

    test("Ask for approval… shows the message as text, and again when it changed, before it sends it", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalAsk(page);
        const layout = { root: ASK_DIALOG, measure: inboxRepoLayout };
        await askFromSettings(page);
        const parts = page.locator("#approval-ask-parts");
        await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
        for (const text of ["In Payments/Releases, as Ada Example (ada@contoso.com), once.", `Warning: ${OUTSIDERS}`, MARKUP, "<b>failed</b>"]) {
          await expect(parts).toContainText(text);
        }
        await expect(parts.locator(".message-preview")).toHaveText(askPreview().text);
        await expect(parts.locator("img, b")).toHaveCount(0);
        await holdToTheCheck(page, testInfo, found, "Ask for approval, the message", layout);

        fake.outcome = { state: "changed", text: "Nothing was sent: it changed.", preview: askPreview({ id: "preview-2", text: "Hi Ben, could you approve it?" }) };
        await askSend(page);
        await expect(page.locator("#approval-ask-said")).toHaveText("Nothing was sent: it changed.");
        await expect(parts.locator(".message-preview")).toHaveText("Hi Ben, could you approve it?");
        await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
        await page.keyboard.press("Enter");
        expect(fake.confirmed).toEqual([{ id: "preview-1" }]);
        await holdToTheCheck(page, testInfo, found, "Ask for approval, changed since", layout);

        fake.outcome = pullCards().sent;
        await askSend(page);
        await expect(page.locator("#approval-ask-said")).toContainText("Sent: asked Ana Silva");
        expect(fake.confirmed).toEqual([{ id: "preview-1" }, { id: "preview-2" }]);
      });
    });

    test("Ask for approval… shows who gets the mail, who doesn't and its text, beside the message", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        await routeApprovalAsk(page, askPreview({ mail: askMail() }));
        await askFromSettings(page);
        const parts = page.locator("#approval-ask-parts");
        await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
        await expect(parts).toContainText("By mail to 1 person, as Ada Example (ada@contoso.com), once.");
        await expect(parts.getByRole("list", { name: "Who gets the mail", exact: true })).toHaveText("Ana Silva, ana@contoso.com");
        await expect(parts.getByRole("list", { name: "Not mailed", exact: true }).getByRole("listitem")).toHaveText([
          `${MARKUP}: you haven't confirmed who they are`, "Dana Reyes: opened the pull request",
        ]);
        await expect(parts.getByRole("group", { name: "The mail", exact: true })).toHaveText(askMail().text);
        await expect(parts.locator("img, b")).toHaveCount(0);
        await holdToTheCheck(page, testInfo, found, "Ask for approval, with a mail", { root: ASK_DIALOG, measure: inboxRepoLayout });
      });
    });

    test("Ask for approval… says that it sends, and takes no second Send meanwhile", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalAsk(page);
        let answer;
        fake.sends = new Promise((resolve) => { answer = resolve; });
        fake.outcome = pullCards().sent;
        await askFromSettings(page);
        await askSend(page);
        const send = page.locator("#approval-ask-send");
        await expect(send).toHaveText("Sending…");
        await expect(send).toBeFocused();
        await expect(page.locator("#approval-ask-links")).toHaveAttribute("readonly", "");
        await page.keyboard.press("Enter");
        await holdToTheCheck(page, testInfo, found, "Ask for approval, sending", { root: ASK_DIALOG, measure: inboxRepoLayout });
        answer();
        await expect(page.locator("#approval-ask-said")).toContainText("Sent: asked Ana Silva");
        expect(fake.confirmed).toEqual([{ id: "preview-1" }]);
      });
    });

    test("Ask for approval… says why it sent nothing: refused, or none left to ask for", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalAsk(page);
        const layout = { root: ASK_DIALOG, measure: inboxRepoLayout };
        const show = page.locator("#approval-ask-show");
        const send = page.locator("#approval-ask-send");
        fake.sendRefusal = `nothing was sent: ${WEB} has all of today's messages, 20: ask again tomorrow`;
        await askFromSettings(page);
        await askSend(page);
        await expect(page.locator("#approval-ask-error")).toHaveText(fake.sendRefusal);
        await expect(show).toHaveText("Look again");
        await expect(show).toBeFocused();
        await expect(send).toBeHidden();
        await holdToTheCheck(page, testInfo, found, "Ask for approval, Send refused", layout);

        fake.sendRefusal = null;
        fake.outcome = {
          state: "changed", text: "Nothing was sent: none of its pull requests can be asked for any more.", preview: askNothingReady(),
        };
        await page.keyboard.press("Enter");
        await askSend(page);
        await expect(page.locator("#approval-ask-said")).toHaveText(fake.outcome.text);
        await expect(page.locator("#approval-ask-error")).toHaveText("");
        await expect(page.locator("#approval-ask-shown-h")).toHaveText("Nothing to send yet");
        await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
        await expect(show).toHaveText("Look again");
        await expect(send).toBeHidden();
        expect(fake.confirmed).toEqual([{ id: "preview-1" }, { id: "preview-1" }]);
        await holdToTheCheck(page, testInfo, found, "Ask for approval, none left to ask for", layout);
      });
    });

    for (const { name, outcome, says, focus, link = false, warns = false } of ASK_ENDS) {
      test(`Ask for approval… says how sending ended: ${name}`, async ({ signedIn: page }, testInfo) => {
        await heldToTheCheck(testInfo, async (found) => {
          const fake = await routeApprovalAsk(page);
          fake.outcome = outcome;
          await askFromSettings(page);
          await askSend(page);
          const said = page.locator("#approval-ask-said");
          await expect(said.locator("span").first()).toHaveText(says);
          await expect(said).toHaveClass(warns ? /warn-text/ : /^(?!.*warn-text)/);
          await expect(said.locator("img, b")).toHaveCount(0);
          await expect(said.getByRole("link")).toHaveCount(link ? 1 : 0);
          await expect(page.locator(focus)).toBeFocused();
          await expect(page.locator("#approval-ask-send")).toBeHidden();
          expect(fake.confirmed).toEqual([{ id: "preview-1" }]);
          await holdToTheCheck(page, testInfo, found, `Ask for approval, ${name}`, { root: ASK_DIALOG, measure: inboxRepoLayout });
          await page.keyboard.press("Escape");
          await expect(page.locator(ASK_DIALOG)).toBeHidden();
          await expect(page.locator("#approval-ask-open")).toBeFocused();
        });
      });
    }

    test("Ask for approval… opens from the step's card with its pull request, with the keyboard alone", async ({ signedIn: page }, testInfo) => {
      await heldToTheCheck(testInfo, async (found) => {
        const fake = await routeApprovalAsk(page);
        await openApprovalStep(page, pullCards().none);
        const more = page.locator(STEP_CARD).getByRole("button", { name: `More… for pull request #${PULL}`, exact: true });
        await tabTo(page, more, { max: 200 });
        await page.keyboard.press("Enter");
        await expect(page.locator(STEP_CARD).getByRole("menuitem", { name: /^Ask for approval…/ })).toBeFocused();
        await holdToTheCheck(page, testInfo, found, "A step's More… menu", { root: STEP_CARD });
        await page.keyboard.press("Enter");
        await expect(page.locator("#approval-ask-links")).toHaveValue(ASK_LINK);
        await expect(page.locator("#approval-ask-shown-h")).toBeFocused();
        expect(fake.asked).toEqual([{ links: [ASK_LINK] }]);
        expect(fake.confirmed).toEqual([]);
        await page.keyboard.press("Escape");
        await expect(page.locator(ASK_DIALOG)).toBeHidden();
        await expect(more).toBeFocused();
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
