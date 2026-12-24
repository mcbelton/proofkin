// The UX check of Settings › Stand-in's Messages (#2749, ui/standin.js), on synthetic lists of 56
// messages (e2e/ux/standin-messages.mjs), at a desktop's window and a phone's (390 px), in the
// light and dark themes (the standin-messages projects): the views and their counts, the search by
// who asked, where and the question's words, the decision filter, no match and Clear, Show N more,
// the list's keys and Previous and Next with their focus shown, the message picked kept by its ID
// when the lists are read again, each action reaching the message it shows, a question of 10,000
// characters and a token with no spaces without the page running sideways, and, on a phone, Back
// giving the list back as it was. Picking, reading and moving between messages write nothing: no
// reply is sent and no answer marked. The reading pane's response card and View reply, and the
// replies Answer… and Edit… open in it (no dialog), each at both sizes: where a reply goes shown
// before it is sent, sent once for its own message, then the next that waits; a held draft's edit
// saved, then sent as edited; each message's reply kept across Previous, Next and a refresh while
// a slow draft lands only in its own reply; Hide, Escape and Resume; Discard asking first; and a
// reply whose destination a refresh moved asking before it is sent. A draft's questions for the
// owner (#3801) show in the list and the pane, and a typed answer and the open message are there
// after a reload. A reply opens with its questions, Draft and Context… in view (#3803). Every
// request Messages sends is answered by the check's own routes; the rest goes to the test agent.
import { test, expect } from "../ux/fixtures.mjs";
import { PHONE_WIDTH } from "../ux/rules.mjs";
import { describeFailures } from "../ux/run.mjs";
import { holdToTheCheck, tabTo } from "../ux/standin-setup.mjs";
import {
  DRAFT, INVOICES, LONG, LONG_TOKEN, MESSAGES, MESSAGE_COUNT, PRACTICE, TOKEN, UNNAMED, WAITING, addNewest, askFirst, forget, holdRequest,
  idOf, messagesLayout, messagesState, routeMessages,
} from "../ux/standin-messages.mjs";

/** The window sizes: a desktop's and a phone's. */
const SIZES = [
  { width: 1440, height: 900 },
  { width: PHONE_WIDTH, height: 844 },
];

/** Messages, as the UX check holds it. */
const ROOT = "#settings-standin .standin-messages";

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

/** Opens the agent's page with Messages' requests answered from a fresh state, then Settings ›
 * Stand-in once Messages has its lists. Returns the state. */
async function openMessages(page, agent) {
  const state = await routeMessages(page, messagesState());
  await page.goto(agent.link);
  await expect(page.locator("#me-name")).toHaveText("boss");
  await page.evaluate(() => { location.hash = "#settings/standin"; });
  await expect(page.locator("#settings-standin-h")).toBeVisible();
  await expect(page.locator("#standin-view-all")).toHaveText(`All messages (${MESSAGE_COUNT})`);
  return state;
}

const rows = (page) => page.locator("#standin-messages .standin-row-open");
const rowOf = (page, id) => page.locator(`#standin-messages .standin-row-open[data-id="${id}"]`);
const listed = (page) => rows(page).evaluateAll((buttons) => buttons.map((b) => b.dataset.id));
const shown = (page, id) => page.locator(`#standin-reader-body .standin-message[data-id="${id}"]`);
const narrow = (page) => page.viewportSize().width === PHONE_WIDTH;
const status = (page) => page.locator("#standin-messages-status");
const writes = (state) => state.writes.map((w) => `${w.method} ${w.path}`);

/** Shows the message `id` from its row, giving the list back first where the message shown took
 * its place (a phone). */
async function pick(page, id) {
  const back = page.locator("#standin-reader-back");
  if (await back.isVisible()) await back.click();
  await rowOf(page, id).click();
  await expect(shown(page, id)).toBeVisible();
  await expect(rowOf(page, id)).toHaveAttribute("aria-current", "true");
}

/** Lists the view `view` (waiting or all). */
async function view(page, name) {
  await page.locator(`#standin-view-${name}`).click();
  await expect(page.locator(`#standin-view-${name}`)).toHaveAttribute("aria-pressed", "true");
}

/** `locator` has the focus, and shows it: it matches :focus-visible and draws an outline. */
async function expectFocusShown(locator) {
  await expect(locator).toBeFocused();
  const drawn = await locator.evaluate((el) => {
    const style = getComputedStyle(el);
    return el.matches(":focus-visible") && style.outlineStyle !== "none" && parseFloat(style.outlineWidth) > 0;
  });
  expect(drawn, `${locator} shows its focus with an outline`).toBe(true);
}

/** Messages shows only the message picked where it is narrow (a phone), with Back to the list;
 * else the list beside it. */
async function expectReading(page) {
  if (narrow(page)) {
    await expect(page.locator("#standin-messages-pane")).toBeHidden();
    await expect(page.locator("#standin-reader-back")).toBeVisible();
  } else {
    await expect(page.locator("#standin-messages-pane")).toBeVisible();
    await expect(page.locator("#standin-reader-back")).toBeHidden();
  }
  await expect(page.locator("#standin-reader")).toBeVisible();
}

/** `locator` shows whole in the window, with nothing over it, as one of the pane's bars would be. */
async function expectUncovered(locator) {
  await expect(locator).toBeInViewport({ ratio: 1 });
  await expect.poll(() => locator.evaluate((el) => {
    const { left, top, width, height } = el.getBoundingClientRect();
    return [3, height / 2, height - 3].every((y) => el.contains(document.elementFromPoint(left + width / 2, top + y)));
  }), `${locator} shows with nothing over it`).toBe(true);
}

/** The page and Messages don't run sideways. */
async function expectNoSideways(page) {
  expect(await page.evaluate(messagesLayout, { root: ROOT })).toEqual([]);
}

test.describe("Stand-in Messages", () => {
  for (const size of SIZES) {
    test.describe(`${size.width} × ${size.height} px`, () => {
      test.use({ viewport: size });

      test("lists 56 mixed messages, searches by who, where and words, filters by decision, and shows 20 more at a time", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const search = page.locator("#standin-messages-search");
        const kind = page.locator("#standin-log-kind");
        const reset = page.locator("#standin-messages-reset");
        const more = page.locator("#standin-messages-more");

        // Waiting for you first, as something waits: oldest first, its count by each view.
        await expect(page.locator("#standin-view-waiting")).toHaveAttribute("aria-pressed", "true");
        await expect(page.locator("#standin-view-waiting")).toHaveText(`Waiting for you (${WAITING.length})`);
        expect(await listed(page)).toEqual(WAITING);
        await expect(status(page)).toHaveText(`${WAITING.length} messages wait for you.`);
        await expect(page.locator("#standin-reader-h")).toHaveText("No message picked");
        // An asker with no display name in a chat with no name: their IDs, never "undefined".
        await expect(rowOf(page, UNNAMED).locator(".standin-row-name")).toHaveText(MESSAGES[10].asker.id);
        await expect(rowOf(page, UNNAMED).locator(".standin-row-meta")).toContainText(`${MESSAGES[10].where} · `);
        await expect(rows(page).filter({ hasText: "undefined" })).toHaveCount(0);

        // All messages, newest first, 20 at a time: Show 20 more gives focus to the first it adds.
        await view(page, "all");
        expect(await listed(page)).toEqual(MESSAGES.slice(0, 20).map((e) => e.id));
        await expect(status(page)).toHaveText(`${MESSAGE_COUNT} messages; showing the newest 20.`);
        await expect(more).toHaveText("Show 20 more");
        await more.click();
        await expect(rows(page)).toHaveCount(40);
        await expect(rows(page).nth(20)).toBeFocused();
        await expect(more).toHaveText("Show 16 more");
        await more.click();
        await expect(rows(page)).toHaveCount(MESSAGE_COUNT);
        await expect(rows(page).nth(40)).toBeFocused();
        await expect(more).toBeHidden();
        await expect(status(page)).toHaveText(`${MESSAGE_COUNT} messages.`);
        await expect(reset).toBeHidden();

        // The search: by who asked, by where (all its words), by words of the question.
        for (const [words, want] of [
          ["johanna", [TOKEN]],
          ["payments on-call", MESSAGES.filter((e) => e.chat_name === "Payments on-call").map((e) => e.id)],
          ["vendor invoices", [INVOICES]],
        ]) {
          await search.fill(words);
          await expect(status(page)).toHaveText(want.length === 1
            ? `1 of ${MESSAGE_COUNT} messages matches.`
            : `${want.length} of ${MESSAGE_COUNT} messages match.`);
          expect(await listed(page), `searching "${words}"`).toEqual(want);
          await expect(reset).toBeVisible();
        }

        // No match: says so, in the words searched, with no Show more.
        await search.fill("zeppelin");
        await expect(page.locator("#standin-messages li.empty")).toHaveText("No message matches “zeppelin”.");
        await expect(status(page)).toHaveText(`None of ${MESSAGE_COUNT} messages matches.`);
        await expect(more).toBeHidden();

        // The decision filter, alone, then with a search that matches none of its messages.
        await search.fill("");
        const skipped = MESSAGES.filter((e) => e.decision === "skip").map((e) => e.id);
        await kind.selectOption("skip");
        await expect(status(page)).toHaveText(`${skipped.length} of ${MESSAGE_COUNT} messages match.`);
        expect(await listed(page)).toEqual(skipped);
        await expect(rows(page).locator(".badge")).toHaveText(skipped.map(() => "Skipped"));
        const answered = MESSAGES.filter((e) => e.decision === "answer").map((e) => e.id);
        await kind.selectOption("answer");
        // The list draws what it holds at once, then the agent's answer for the decision.
        await expect.poll(() => listed(page)).toEqual(answered.slice(0, 20));
        await search.fill("zeppelin");
        await expect(page.locator("#standin-messages li.empty")).toHaveText("No message matches “zeppelin” with the decision picked.");

        // Clear search and filter: the whole list again, from its first 20, focus in the search.
        await reset.click();
        await expect(search).toBeFocused();
        await expect(search).toHaveValue("");
        await expect(kind).toHaveValue("");
        await expect(reset).toBeHidden();
        await expect(status(page)).toHaveText(`${MESSAGE_COUNT} messages; showing the newest 20.`);
        await expect(rows(page)).toHaveCount(20);

        // Waiting for you with no match says it of the messages that wait.
        await view(page, "waiting");
        await search.fill("zeppelin");
        await expect(page.locator("#standin-messages li.empty")).toHaveText("No message that waits for you matches “zeppelin”.");
        await expect(status(page)).toHaveText(`None of ${WAITING.length} messages matches.`);
        await search.fill("");
        await expectNoSideways(page);
        expect(state.sent, "listing, searching and filtering write nothing").toEqual([]);
      });

      test("moves through the list with its keys and through messages with Previous and Next, each showing its focus, writing nothing", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        await view(page, "all");
        await page.locator("#standin-messages-search").focus();
        // The list is one Tab stop: its first row, then the arrow keys, Home and End.
        await tabTo(page, rows(page).nth(0));
        await expect(rows(page).and(page.locator('[tabindex="0"]'))).toHaveCount(1);
        await page.keyboard.press("ArrowDown");
        await expectFocusShown(rows(page).nth(1));
        await page.keyboard.press("End");
        await expectFocusShown(rows(page).nth(19));
        await page.keyboard.press("ArrowUp");
        await expectFocusShown(rows(page).nth(18));
        await page.keyboard.press("Home");
        await expectFocusShown(rows(page).nth(0));
        await expect(page.locator("#standin-reader-h")).toHaveText("No message picked");

        // Enter shows the message: beside the list, focus staying on its row; on a phone, in the
        // list's place, focus on the message.
        await page.keyboard.press("Enter");
        await expect(shown(page, idOf(0))).toBeVisible();
        await expect(rowOf(page, idOf(0))).toHaveAttribute("aria-current", "true");
        await expect(page.locator("#standin-reader-h")).toHaveText(`Message 1 of ${MESSAGE_COUNT}`);
        await expectReading(page);
        await expect(narrow(page) ? page.locator("#standin-reader") : rows(page).nth(0)).toBeFocused();
        await expect(page.locator("#standin-reader-prev")).toBeDisabled();
        // An answered message picked isn't marked.
        await expect(shown(page, idOf(0)).locator(".standin-mark-right")).toHaveAttribute("aria-pressed", "false");
        await expect(shown(page, idOf(0)).locator(".standin-mark-wrong")).toHaveAttribute("aria-pressed", "false");

        // Next, by the keyboard, past the 20 rows shown: the list shows 20 more.
        const next = page.locator("#standin-reader-next");
        await tabTo(page, next);
        for (let at = 2; at <= 21; at += 1) {
          await page.keyboard.press("Enter");
          await expect(page.locator("#standin-reader-h")).toHaveText(`Message ${at} of ${MESSAGE_COUNT}`);
        }
        await expect(shown(page, idOf(20))).toBeVisible();
        await expect(rowOf(page, idOf(20))).toHaveAttribute("aria-current", "true");
        await expect(rows(page).and(page.locator('[aria-current="true"]'))).toHaveCount(1);
        await expect(rows(page)).toHaveCount(40);
        await expectFocusShown(next);
        // Previous, back one.
        const previous = page.locator("#standin-reader-prev");
        await tabTo(page, previous, { back: true });
        await page.keyboard.press("Enter");
        await expect(page.locator("#standin-reader-h")).toHaveText(`Message 20 of ${MESSAGE_COUNT}`);
        await expect(shown(page, idOf(19))).toBeVisible();
        await expectFocusShown(previous);

        // Through the messages that wait, the held draft and the answer to grade among them:
        // nothing is sent, graded or marked done.
        await view(page, "waiting");
        await pick(page, WAITING[0]);
        for (let at = 2; at <= WAITING.length; at += 1) {
          await next.click();
          await expect(shown(page, WAITING[at - 1])).toBeVisible();
        }
        await expect(next).toBeDisabled();
        await expect(page.locator("#standin-reader-h")).toHaveText(`Message ${WAITING.length} of ${WAITING.length}`);
        await expect(page.locator("#standin-view-waiting")).toHaveText(`Waiting for you (${WAITING.length})`);
        expect(state.sent, "picking and moving between messages write nothing").toEqual([]);
      });

      test("keeps the message picked by its ID when the lists are read again", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        await view(page, "all");
        await pick(page, idOf(4));
        await expect(page.locator("#standin-reader-h")).toHaveText(`Message 5 of ${MESSAGE_COUNT}`);
        const focused = narrow(page) ? page.locator("#standin-reader") : rowOf(page, idOf(4));
        await expect(focused).toBeFocused();

        // A newer message arrives: the one picked stays picked, now 6th, and keeps its focus.
        addNewest(state);
        await page.evaluate(() => loadStandinLog());
        await expect(page.locator("#standin-view-all")).toHaveText(`All messages (${MESSAGE_COUNT + 1})`);
        await expect(page.locator("#standin-reader-h")).toHaveText(`Message 6 of ${MESSAGE_COUNT + 1}`);
        await expect(shown(page, idOf(4))).toBeVisible();
        await expect(rowOf(page, idOf(4))).toHaveAttribute("aria-current", "true");
        await expect(rows(page).and(page.locator('[aria-current="true"]'))).toHaveCount(1);
        expect((await listed(page))[0]).toBe("msg-new");
        await expectReading(page);
        await expect(focused).toBeFocused();

        // Read again with nothing changed, it stays as it is.
        await page.evaluate(() => loadStandinLog());
        await expect(page.locator("#standin-reader-h")).toHaveText(`Message 6 of ${MESSAGE_COUNT + 1}`);
        await expect(focused).toBeFocused();

        // The message leaves the log: nothing is picked, and no other message takes its place.
        forget(state, idOf(4));
        await page.evaluate(() => loadStandinLog());
        await expect(page.locator("#standin-reader-h")).toHaveText("No message picked");
        await expect(page.locator("#standin-reader-body")).toHaveText("Pick a message in the list to read it here.");
        await expect(rows(page).and(page.locator('[aria-current="true"]'))).toHaveCount(0);
        expect(state.sent, "reading the lists again writes nothing").toEqual([]);
      });

      test("acts on the message shown: Done, Send, Discard, Grade, Right and Wrong each reach its own ID", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const card = (id) => page.locator(`#standin-reader .standin-message[data-id="${id}"]`);

        // Done on the second message that waits, not the first: the next that waits shows, focus
        // on its Done.
        const [first, second, third] = WAITING;
        await pick(page, second);
        expect(state.sent, "picking a message writes nothing").toEqual([]);
        await card(second).locator(".standin-done").click();
        await expect.poll(() => writes(state)).toEqual([`POST /api/standin/queue/${second}/done`]);
        await expect(page.locator("#standin-view-waiting")).toHaveText(`Waiting for you (${WAITING.length - 1})`);
        await expect(rowOf(page, second)).toHaveCount(0);
        await expect(rowOf(page, first)).toBeVisible({ visible: !narrow(page) });
        await expect(card(third).locator(".standin-done")).toBeFocused();

        // The held draft: Discard asks, naming its asker; Cancel sends nothing. Send posts it.
        await pick(page, DRAFT);
        const discard = card(DRAFT).locator(".standin-draft-discard");
        await discard.click();
        await expect(page.locator("#confirm-dialog")).toBeVisible();
        await expect(page.locator("#confirm-h")).toHaveText("Discard the stand-in's answer to Alex Wilber?");
        await page.locator("#confirm-cancel").click();
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(discard).toBeFocused();
        expect(writes(state)).toHaveLength(1);
        await card(DRAFT).locator(".standin-draft-send").click();
        await expect.poll(() => writes(state).slice(1)).toEqual([`POST /api/standin/queue/${DRAFT}/send`]);
        await expect(rowOf(page, DRAFT)).toHaveCount(0);

        // The answer to grade: Grade… names its asker; Cancel sends nothing; Save grade grades it.
        await pick(page, PRACTICE);
        await card(PRACTICE).locator(".standin-grade").click();
        await expect(page.locator("#standin-grade-dialog")).toBeVisible();
        await expect(page.locator("#standin-grade-h")).toHaveText("Grade the answer to Diego Siciliani");
        await page.locator("#standin-grade-cancel").click();
        await expect(page.locator("#standin-grade-dialog")).toBeHidden();
        await expect(card(PRACTICE).locator(".standin-grade")).toBeFocused();
        expect(writes(state)).toHaveLength(2);
        await card(PRACTICE).locator(".standin-grade").click();
        await page.locator('input[name="standin-grade"][value="good"]').check();
        await page.locator("#standin-grade-submit").click();
        await expect(page.locator("#standin-grade-dialog")).toBeHidden();
        await expect.poll(() => writes(state).slice(2)).toEqual([`POST /api/standin/queue/${PRACTICE}/grade`]);
        expect(state.writes[2].body).toEqual({ grade: "good" });
        await expect(page.locator("#standin-view-waiting")).toHaveText(`Waiting for you (${WAITING.length - 3})`);

        // Right and Wrong mark the answer shown, and only it.
        await view(page, "all");
        for (const [id, mark] of [[idOf(0), "right"], [idOf(9), "wrong"]]) {
          await pick(page, id);
          const button = card(id).locator(`.standin-mark-${mark}`);
          await button.click();
          await expect(button).toHaveAttribute("aria-pressed", "true");
          await expect(button).toBeFocused();
        }
        await expect.poll(() => writes(state).slice(3)).toEqual([
          `POST /api/standin/log/${idOf(0)}/mark`, `POST /api/standin/log/${idOf(9)}/mark`,
        ]);
        expect(state.writes.slice(3).map((w) => w.body)).toEqual([{ mark: "right" }, { mark: "wrong" }]);
        expect(state.sent, "only the actions pressed write").toEqual(writes(state));
      });

      test("shows a question of 10,000 characters and a token with no spaces without running sideways", async ({ page, agent }, testInfo) => {
        test.setTimeout(300000);
        const state = await openMessages(page, agent);
        await heldToTheCheck(testInfo, async (found) => {
          const check = async (screen) => {
            await expectNoSideways(page);
            await holdToTheCheck(page, testInfo, found, `Messages: ${screen}`, { root: ROOT, measure: messagesLayout });
          };
          await check("Waiting for you");

          // A long question's row shows its start, on one line, cut at 200 characters.
          const preview = await rowOf(page, LONG).locator(".standin-row-preview").textContent();
          expect(preview.length).toBeLessThanOrEqual(200);
          expect(preview.endsWith("…")).toBe(true);
          expect(preview).not.toContain("\n");

          // In the reading pane, clamped with Show the whole question, then shown whole.
          await pick(page, LONG);
          const question = shown(page, LONG).locator(".standin-question-text");
          const more = shown(page, LONG).locator(".standin-question-more");
          await expect(more).toHaveText("Show the whole question");
          await expect(question).toHaveClass(/clamped/);
          await check("a question of 10,000 characters");
          await more.click();
          await expect(more).toHaveAttribute("aria-expanded", "true");
          await expect(question).not.toHaveClass(/clamped/);
          await expect(question.locator("ol li")).not.toHaveCount(0);
          await check("a question of 10,000 characters, shown whole");

          // A token of 400 characters with no spaces, in the question and the reply, wraps.
          await view(page, "all");
          await pick(page, TOKEN);
          await expect(shown(page, TOKEN).locator(".standin-question-text")).toContainText(LONG_TOKEN);
          await expect(shown(page, TOKEN).locator(".standin-reply")).toContainText(LONG_TOKEN);
          await check("a token with no spaces");
          if (narrow(page)) {
            await page.locator("#standin-reader-back").click();
            await expect(page.locator("#standin-messages-pane")).toBeVisible();
          }
          await search(page, "johanna");
          await check("a token with no spaces, searched");
        });
        expect(state.sent).toEqual([]);
      });

      test("shows the stand-in's response as a card right under the question, with its badge, and View reply moves to it", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        await view(page, "all");
        for (const [id, badge] of [[TOKEN, "Posted"], [DRAFT, "Held"], [PRACTICE, "Practice"], [LONG, "No reply"]]) {
          await pick(page, id);
          const order = await shown(page, id).evaluate((card) => [...card.children].map((n) => n.classList[0]));
          expect(order.slice(0, 3), id).toEqual(["standin-message-head", "standin-question", "standin-response"]);
          await expect(shown(page, id).locator(".standin-response-head")).toContainText("Stand-in (AI) response");
          await expect(shown(page, id).locator(".standin-response-head .badge")).toHaveText(badge);
        }

        // The question shown whole, View reply in the bar jumps past it to the response.
        const card = shown(page, LONG);
        await card.locator(".standin-question-more").click();
        await expect(card.locator(".standin-question-text")).not.toHaveClass(/clamped/);
        await card.locator(".standin-message-bar .standin-view-reply").click();
        await expect(card.locator(".standin-response")).toBeFocused();
        await expect(card.locator(".standin-response")).toBeInViewport();
        await expectNoSideways(page);
        expect(state.sent, "reading a response and jumping to it write nothing").toEqual([]);
      });

      test("Answer… opens a reply under the response, not a dialog, says where it goes, sends it once for that message and shows the next that waits", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const [, second, third] = WAITING;
        const entry = MESSAGES.find((e) => e.id === second);
        await pick(page, second);
        await shown(page, second).locator(".standin-answer").click();
        const reply = page.locator(`#standin-compose-${second}`);
        await expect(reply).toBeVisible();
        await expect(page.locator("dialog[open]")).toHaveCount(0);
        const at = await shown(page, second).evaluate((card) => {
          const kids = [...card.children];
          return [kids.findIndex((n) => n.classList.contains("standin-response")), kids.findIndex((n) => n.classList.contains("standin-compose"))];
        });
        expect(at[1], "the reply sits right under the response").toBe(at[0] + 1);
        const text = page.locator(`#standin-compose-${second}-text`);
        await expect(text).toBeFocused();
        await expect(page.locator(`#standin-compose-${second}-to`))
          .toHaveText(`Goes to ${entry.asker.name} in the ${entry.chat_name} chat, quoting the question.`);
        await expect(rowOf(page, second).locator(".standin-row-unsent")).toHaveCount(1);
        await text.fill("Yes, before Friday.");
        await expectNoSideways(page);
        expect(state.sent, "opening and writing a reply write nothing").toEqual([]);

        await page.locator(`#standin-compose-${second}-submit`).click();
        await expect.poll(() => writes(state)).toEqual([`POST /api/standin/queue/${second}/answer`]);
        expect(state.writes[0].body).toEqual({ text: "Yes, before Friday.", send: true, topic: null, drafted: false });
        await expect(reply).toHaveCount(0);
        await expect(page.locator("#standin-view-waiting")).toHaveText(`Waiting for you (${WAITING.length - 1})`);
        await expect(shown(page, third)).toBeVisible();
        await expect(shown(page, third).locator(".standin-answer")).toBeFocused();
        await expectReading(page);
        expect(state.sent).toEqual(writes(state));
      });

      test("Edit… on a held draft opens in the pane: Save draft keeps the edit, then Send posts it as edited", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const held = MESSAGES.find((e) => e.id === DRAFT);
        await pick(page, DRAFT);
        await shown(page, DRAFT).locator(".standin-draft-edit").click();
        await expect(page.locator("dialog[open]")).toHaveCount(0);
        const text = page.locator(`#standin-compose-${DRAFT}-text`);
        await expect(text).toBeFocused();
        await expect(text).toHaveValue(held.draft.answer);
        await expect(page.locator(`#standin-compose-${DRAFT}-to`)).toHaveText(
          `Send posts it in the ${held.chat_name} chat, quoting the question, with the stand-in's label and a note that you reviewed it.`);
        await text.fill("Yes: it ships tonight at 21:00.");
        await page.locator(`#standin-compose-${DRAFT}-save-edit`).click();
        await expect.poll(() => writes(state)).toEqual([`POST /api/standin/queue/${DRAFT}/edit`]);
        expect(state.writes[0].body).toEqual({ text: "Yes: it ships tonight at 21:00." });
        await expect(page.locator(`#standin-compose-${DRAFT}`)).toHaveCount(0);
        await expect(shown(page, DRAFT).locator(".standin-draft-edit")).toBeFocused();
        await expect(shown(page, DRAFT).locator(".standin-response")).toContainText("Yes: it ships tonight at 21:00.");

        // Edit… again starts from the saved edit; Send posts it as edited, and the next message
        // that waits shows, focus on its first button.
        await shown(page, DRAFT).locator(".standin-draft-edit").click();
        await expect(text).toHaveValue("Yes: it ships tonight at 21:00.");
        await text.fill("On Friday.");
        await page.locator(`#standin-compose-${DRAFT}-submit`).click();
        await expect.poll(() => writes(state).slice(1)).toEqual([`POST /api/standin/queue/${DRAFT}/send`]);
        expect(state.writes[1].body).toEqual({ text: "On Friday." });
        await expect(rowOf(page, DRAFT)).toHaveCount(0);
        const next = WAITING[WAITING.indexOf(DRAFT) + 1];
        await expect(shown(page, next)).toBeVisible();
        await expect(shown(page, next).locator(".standin-answer")).toBeFocused();
        expect(state.sent).toEqual(writes(state));
      });

      test("keeps each message's reply across Previous, Next and a refresh while a slow draft is made, which lands only in its own reply", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const [a, b] = WAITING;
        await pick(page, a);
        await shown(page, a).locator(".standin-answer").click();
        const aText = page.locator(`#standin-compose-${a}-text`);
        await aText.fill("Mine for the first.");

        // Next: the other message shows without the first one's reply, and gets a reply of its own.
        await page.locator("#standin-reader-next").click();
        await expect(shown(page, b)).toBeVisible();
        await expect(page.locator(`#standin-compose-${a}`)).toHaveCount(0);
        await shown(page, b).locator(".standin-answer").click();
        const release = holdRequest(state, "POST", `/api/standin/queue/${b}/draft`);
        const draft = page.locator(`#standin-compose-${b}-draft`);
        await draft.click();
        await expect(draft).toHaveText("Drafting…");

        // Previous, while the model drafts: the first reply as it was left, typed in again.
        await page.locator("#standin-reader-prev").click();
        await expect(shown(page, a)).toBeVisible();
        await expect(aText).toHaveValue("Mine for the first.");
        await aText.fill("Mine for the first, edited.");
        await expect(page.locator("#standin-reader .standin-compose")).toHaveCount(1);

        // A refresh brings a new message: the reply being typed keeps its text and its focus.
        addNewest(state);
        await page.evaluate(() => loadStandinLog());
        await expect(page.locator("#standin-view-all")).toHaveText(`All messages (${MESSAGE_COUNT + 1})`);
        await expect(shown(page, a)).toBeVisible();
        await expect(aText).toBeFocused();
        await expect(aText).toHaveValue("Mine for the first, edited.");
        await expect(rowOf(page, a).locator(".standin-row-unsent")).toHaveCount(1);
        await expect(rowOf(page, b).locator(".standin-row-unsent")).toHaveCount(1);

        // The draft comes back: it lands in the second reply only.
        release();
        await expect.poll(() => writes(state)).toEqual([`POST /api/standin/queue/${b}/draft`]);
        await expect(aText).toHaveValue("Mine for the first, edited.");
        await page.locator("#standin-reader-next").click();
        await expect(page.locator(`#standin-compose-${b}-text`)).toHaveValue(`A draft for ${b}.`);
        await expect(draft).toHaveText("Draft");
        await expectNoSideways(page);
        expect(state.sent, "only the draft reached the agent").toEqual([`POST /api/standin/queue/${b}/draft`]);
      });

      test("Hide and Escape fold a reply that Resume brings back, and discarding a changed one asks first", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const [a] = WAITING;
        await pick(page, a);
        await shown(page, a).locator(".standin-answer").click();
        const text = page.locator(`#standin-compose-${a}-text`);
        await text.fill("Keep this.");
        await page.locator(`#standin-compose-${a}-hide`).click();
        const folded = page.locator(`#standin-compose-${a}-held`);
        await expect(folded).toContainText("Your answer, not sent: Keep this.");
        await expect(folded.locator(".standin-compose-resume")).toBeFocused();
        await expect(rowOf(page, a).locator(".standin-row-unsent")).toHaveCount(1);
        await folded.locator(".standin-compose-resume").click();
        await expect(text).toBeFocused();
        await expect(text).toHaveValue("Keep this.");
        await page.keyboard.press("Escape");
        await expect(folded.locator(".standin-compose-resume")).toBeFocused();

        // Discard asks: Keep editing keeps the reply; Discard drops it, focus back on Answer….
        await folded.locator(".standin-compose-drop").click();
        await expect(page.locator("#confirm-dialog")).toBeVisible();
        await expect(page.locator("#confirm-h")).toHaveText("Discard your answer?");
        await page.locator("#confirm-cancel").click();
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(folded).toContainText("Keep this.");
        await folded.locator(".standin-compose-drop").click();
        await expect(page.locator("#confirm-dialog")).toBeVisible();
        await page.locator("#confirm-ok").click();
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(folded).toHaveCount(0);
        await expect(shown(page, a).locator(".standin-answer")).toBeFocused();
        await expect(rowOf(page, a).locator(".standin-row-unsent")).toHaveCount(0);
        expect(state.sent, "hiding, resuming and discarding a reply write nothing").toEqual([]);
      });

      test("never sends a reply somewhere else silently: a refresh that moves it says so, and sending asks first", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const [a, b] = WAITING;
        const who = MESSAGES.find((e) => e.id === a).asker.name;
        await pick(page, a);
        await shown(page, a).locator(".standin-answer").click();
        const text = page.locator(`#standin-compose-${a}-text`);
        await text.fill("Yes.");

        // The agent now posts it in another chat: the reply says so after a refresh.
        const moved = "the Platform standup chat, quoting the question";
        state.log = state.log.map((e) => (e.id === a ? { ...e, send_to: { ...e.send_to, shown: moved } } : e));
        await page.evaluate(() => loadStandinLog());
        const notice = page.locator(`#standin-compose-${a}-notice`);
        await expect(notice).toBeVisible();
        await expect(notice).toContainText("Where this goes changed since you started");
        await expect(page.locator(`#standin-compose-${a}-to`)).toHaveText(`Goes to ${who} in ${moved}.`);

        // Sending asks first: Cancel sends nothing and keeps the reply.
        const submit = page.locator(`#standin-compose-${a}-submit`);
        await submit.click();
        await expect(page.locator("#confirm-dialog")).toBeVisible();
        await expect(page.locator("#confirm-h")).toHaveText(`Send your reply to ${who} in the new place?`);
        await page.locator("#confirm-cancel").click();
        await expect(page.locator("#confirm-dialog")).toBeHidden();
        await expect(text).toHaveValue("Yes.");
        expect(state.sent, "Cancel sends nothing").toEqual([]);

        // Another message shown meanwhile doesn't get it; confirmed, it goes for its own message.
        await page.locator("#standin-reader-next").click();
        await expect(shown(page, b)).toBeVisible();
        await expect(shown(page, b).locator(".standin-compose")).toHaveCount(0);
        await page.locator("#standin-reader-prev").click();
        await submit.click();
        await expect(page.locator("#confirm-dialog")).toBeVisible();
        await page.locator("#confirm-ok").click();
        await expect.poll(() => writes(state)).toEqual([`POST /api/standin/queue/${a}/answer`]);
        expect(state.writes[0].body.text).toBe("Yes.");
        await expect(shown(page, b)).toBeVisible();
        await expect(shown(page, b).locator(".standin-answer")).toBeFocused();
      });

      test("opens a reply with the questions, Draft and Context… in view, and Draft waits for an answer", async ({ page, agent }) => {
        const state = await openMessages(page, agent);
        const [plain, id] = WAITING;
        const part = (of, name) => page.locator(`#standin-compose-${of}-${name}`);
        await pick(page, plain);
        await shown(page, plain).locator(".standin-answer").click();
        await expect(part(plain, "text")).toBeFocused();
        for (const name of ["draft", "context-toggle"]) await expectUncovered(part(plain, name));

        // The questions kept with the message show as its reply opens after a reload.
        askFirst(state, id, [
          { question: "Which build do they mean?", from: "Megan Bowen in Release crew" },
          { question: "Is Friday still the date?", from: "your earlier answer" },
        ], "They ask for a date only you know");
        await pick(page, id);
        await shown(page, id).locator(".standin-answer").click();
        await part(id, "draft").click();
        await expect(part(id, "question-0")).toBeFocused();
        await page.reload();
        await shown(page, id).locator(".standin-questions-answer").click();
        await expect(part(id, "question-0")).toBeFocused();
        for (const name of ["question-0", "question-1", "draft", "skip", "context-toggle"]) await expectUncovered(part(id, name));
        await expect(part(id, "draft")).toBeDisabled();
        await expect(part(id, "draft-why")).toBeVisible();
        await page.keyboard.type("Build 42");
        await expect(part(id, "draft")).toBeEnabled();
        await expect(part(id, "draft")).toHaveText("Draft with your answers");
        await expectNoSideways(page);
      });

      test("shows a draft's questions in the list and the pane, keeps a typed answer and the open message across a reload", async ({ page, agent }, testInfo) => {
        await heldToTheCheck(testInfo, async (found) => {
          const check = (screen) => holdToTheCheck(page, testInfo, found, `Messages: ${screen}`, { root: ROOT, measure: messagesLayout });
          const state = await openMessages(page, agent);
          const id = WAITING[1];
          askFirst(state, id, [
            { question: "Which build do they mean?", from: "Megan Bowen in Release crew" },
            { question: "Is Friday still the date?", from: "your earlier answer" },
          ], "They ask for a date only you know");
          const field = (question) => page.locator(`#standin-compose-${id} textarea[data-question="${question}"]`);
          await pick(page, id);
          await shown(page, id).locator(".standin-answer").click();
          await page.locator(`#standin-compose-${id}-draft`).click();
          await expect(field("Which build do they mean?")).toBeFocused();

          // The row's badge, the count and the filter find it.
          const back = page.locator("#standin-reader-back");
          if (await back.isVisible()) await back.click();
          await expect(rowOf(page, id).locator(".standin-row-questions")).toHaveText("Questions for you (2)");
          await expect(status(page)).toHaveText(`${WAITING.length} messages wait for you. 1 has questions for you.`);
          await page.locator("#standin-questions-only").check();
          await expect.poll(() => listed(page)).toEqual([id]);
          await check("only those with questions for you");
          await page.locator("#standin-messages-reset").click();
          await expect(page.locator("#standin-questions-only")).not.toBeChecked();

          // A reload opens the message from the address; the pane lists its questions.
          await pick(page, id);
          expect(new URL(page.url()).hash).toBe(`#settings/standin/message/${id}`);
          await page.reload();
          await expect(shown(page, id)).toBeVisible();
          const asked = shown(page, id).locator(".standin-open-questions");
          await expect(asked.locator("h5")).toHaveText("Questions for you (2)");
          await expect(asked.locator("li").first()).toContainText("From: Megan Bowen in Release crew");
          await expect(asked.locator("li").first()).toContainText("Why: They ask for a date only you know.");
          await check("a message's questions for you");

          // Answer the questions: the first has focus, the reason shows, and what is typed is
          // saved without Draft.
          await asked.locator(".standin-questions-answer").click();
          await expect(field("Which build do they mean?")).toBeFocused();
          await expect(page.locator(`#standin-compose-${id}-kind`)).toContainText("They ask for a date only you know.");
          await page.keyboard.type("Build 42");
          await expect(page.locator(`#standin-compose-${id}-questions-saved`)).toHaveText("Your answers are saved.");
          expect(writes(state)).toEqual([`POST /api/standin/queue/${id}/draft`, `POST /api/standin/queue/${id}/answers`]);
          await check("your answers to its questions saved");

          await page.reload();
          await shown(page, id).locator(".standin-questions-answer").click();
          await expect(field("Is Friday still the date?")).toBeFocused();
          await expect(field("Which build do they mean?")).toHaveValue("Build 42");
          await expect(page.locator(`#standin-compose-${id}-kind`)).toContainText("They ask for a date only you know.");
        });
      });
    });
  }

  test.describe(`${PHONE_WIDTH} × 844 px, Back`, () => {
    test.use({ viewport: { width: PHONE_WIDTH, height: 844 } });

    test("gives the list back as it was: its search, filter, scroll and the row of the message shown focused", async ({ page, agent }) => {
      const state = await openMessages(page, agent);
      const pane = page.locator("#standin-messages-pane");
      const back = page.locator("#standin-reader-back");
      await view(page, "all");
      await page.locator("#standin-log-kind").selectOption("take-message");
      await page.locator("#standin-messages-search").fill("contoso");
      const matching = MESSAGES.filter((e) => e.decision === "take-message" && e.asker.id.endsWith("@contoso.com"));
      await expect(status(page)).toHaveText(`${matching.length} of ${MESSAGE_COUNT} messages match.`);
      await expect(rows(page)).toHaveCount(Math.min(matching.length, 20));

      // The list scrolled in itself, and the first row wholly in view there picked.
      await pane.scrollIntoViewIfNeeded();
      const scrolled = await pane.evaluate((el) => {
        el.scrollTop = Math.round((el.scrollHeight - el.clientHeight) / 2);
        return el.scrollTop;
      });
      expect(scrolled, "the list scrolls in itself").toBeGreaterThan(0);
      const id = await pane.evaluate((el) => {
        const top = el.getBoundingClientRect().top;
        return [...el.querySelectorAll(".standin-row-open")].find((b) => b.getBoundingClientRect().top >= top)?.dataset.id;
      });
      expect(id).toBeTruthy();
      const at = matching.findIndex((e) => e.id === id);
      await rowOf(page, id).click();
      await expect(shown(page, id)).toBeVisible();
      await expect(page.locator("#standin-reader")).toBeFocused();
      await expect(page.locator("#standin-reader-h")).toHaveText(`Message ${at + 1} of ${matching.length}`);
      await expectReading(page);
      await expectNoSideways(page);

      // Back, by the keyboard: the list where it was, as searched and filtered, its row focused.
      await tabTo(page, back);
      await page.keyboard.press("Enter");
      await expect(pane).toBeVisible();
      await expect(page.locator("#standin-reader")).toBeHidden();
      await expect(page.locator("#standin-messages-search")).toHaveValue("contoso");
      await expect(page.locator("#standin-log-kind")).toHaveValue("take-message");
      await expect(status(page)).toHaveText(`${matching.length} of ${MESSAGE_COUNT} messages match.`);
      expect(Math.abs((await pane.evaluate((el) => el.scrollTop)) - scrolled)).toBeLessThanOrEqual(1);
      await expectFocusShown(rowOf(page, id));
      await expect(rowOf(page, id)).toHaveAttribute("aria-current", "true");
      await expect(rowOf(page, id)).toBeInViewport();

      // Next before Back: Back focuses the row of the message shown last.
      await page.keyboard.press("Enter");
      await expect(page.locator("#standin-reader")).toBeFocused();
      await page.locator("#standin-reader-next").click();
      const after = matching[at + 1].id;
      await expect(shown(page, after)).toBeVisible();
      await back.click();
      await expect(rowOf(page, after)).toBeFocused();
      await expect(rowOf(page, after)).toHaveAttribute("aria-current", "true");
      await expect(rowOf(page, after)).toBeInViewport();
      await expect(page.locator("#standin-messages-search")).toHaveValue("contoso");
      await expect(page.locator("#standin-log-kind")).toHaveValue("take-message");
      await expectNoSideways(page);
      expect(state.sent, "picking a message and Back write nothing").toEqual([]);
    });
  });
});

/** Searches Messages for `words`. */
async function search(page, words) {
  await page.locator("#standin-messages-search").fill(words);
  await expect(page.locator("#standin-messages-reset")).toBeVisible({ visible: Boolean(words) });
}
