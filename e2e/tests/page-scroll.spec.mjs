// How far the page itself scrolls (#3694). Each pane scrolls in itself, so on a wide window the
// page never scrolls, and on a phone it ends with the pane it shows. Text only a screen reader
// hears (.visually-hidden in ui/app.css) is positioned: in a pane that isn't, it escapes the
// pane's scrolling and stretches the page past the panes, into blank space. Both tests put such
// text far down a pane: the Tasks pane's status lines after its long lists, and the status line of
// a question still running at the end of a long conversation.
import { test, expect } from "../ux/fixtures.mjs";
import { PAGED, servePages } from "../ux/pages.mjs";

const CONVERSATION = "36940000c0ffee01";
const TURNS = 20;

/** How far the page has scrolled, once a wheel or a key had the time to scroll it. */
async function scrolledTo(page) {
  await page.waitForTimeout(500);
  return page.evaluate(() => window.scrollY);
}

const scrollBack = (page) => page.evaluate(() => {
  window.scrollTo(0, 0);
  document.querySelector("#tasks-pane").scrollTop = 0;
});

/** How far the page reaches past its end: the bottom of `pane`, the last one shown, and the
 * layout's padding under it, or the window's when the pane ends above that. */
const pastTheEnd = (page, pane) => page.locator(pane).evaluate((el) => {
  const under = parseFloat(getComputedStyle(el.closest(".layout")).paddingBottom);
  const end = Math.max(window.innerHeight, el.getBoundingClientRect().bottom + window.scrollY + under);
  return document.scrollingElement.scrollHeight - end;
});

/** Serves `page` a long Ask an agent conversation whose last question is still being answered:
 * the test agent's peers answer none, so it can't have one. */
async function serveRunningQuestion(page) {
  const asked = Date.now() - 60 * 60_000;
  const question = (i) => ({ id: `q${i}`, role: "owner", text: `Is part ${i} of the launch ready?`, at_ms: asked + i * 60_000, task: 3694000 + i });
  const messages = Array.from({ length: TURNS }, (_, i) => [
    question(i),
    { id: `a${i}`, role: "answer", by: "local", text: `Part ${i} is ready.`, at_ms: asked + i * 60_000 + 30_000, task: 3694000 + i },
  ]).flat();
  messages.push(question(TURNS));
  const kept = {
    id: CONVERSATION, title: "Check each part of the launch", named_by: "answer", with: { kind: "ask", target: "local", name: "this agent" },
    created_ms: asked, last_activity_ms: messages.at(-1).at_ms, m365: false, pinned: false, answering: true,
  };
  await page.route((url) => url.pathname === "/api/chat/conversations", async (route) => {
    if (route.request().method() !== "GET") return route.fallback();
    const response = await route.fetch();
    const json = await response.json();
    const listed = { ...kept, messages: messages.length };
    return route.fulfill({ response, json: { ...json, conversations: [listed, ...(json.conversations ?? [])] } });
  });
  await page.route((url) => url.pathname === `/api/chat/conversations/${CONVERSATION}`, (route) =>
    route.fulfill({ json: { ...kept, messages, message_count: messages.length } }));
  await page.reload();
  await expect(page.locator("#me-name")).toHaveText("boss");
}

test.describe("on a wide window", () => {
  test.use({ viewport: { width: 1440, height: 900 } });

  test("the page never scrolls behind a long Tasks pane, by the wheel, a key or a jump to a section", async ({ signedIn: page }) => {
    await servePages(page);
    const pane = page.locator("#tasks-pane");
    // The runs are read as their section comes into view (#3182).
    await page.locator("#runs-h").scrollIntoViewIfNeeded();
    await expect(page.locator("#runs-count")).toHaveText(`20 of ${PAGED.runs}`);
    await expect(page.locator("#audit-panel")).toBeVisible();
    await scrollBack(page);
    expect(await pane.evaluate((el) => el.scrollHeight), "the Tasks pane holds more than two windows").toBeGreaterThan(1800);

    // Soft, so a page that scrolls says each way it does.
    expect.soft(await page.evaluate(() => document.scrollingElement.scrollHeight), "the page is as tall as the window").toBe(900);

    await page.locator("#tasks-pane .pane-title").hover();
    await page.mouse.wheel(0, 600);
    expect.soft(await scrolledTo(page), "after the wheel over the Tasks pane").toBe(0);
    expect(await pane.evaluate((el) => el.scrollTop), "the wheel scrolled the Tasks pane").toBeGreaterThan(0);

    await scrollBack(page);
    await page.locator(".topbar .brand").hover();
    await page.mouse.wheel(0, 600);
    expect.soft(await scrolledTo(page), "after the wheel over the top bar").toBe(0);

    // The layout's own padding, left of the panes: nothing takes the focus there.
    await scrollBack(page);
    await page.mouse.click(8, 450);
    await page.keyboard.press("PageDown");
    expect.soft(await scrolledTo(page), "after PageDown on an empty part of the page").toBe(0);

    await scrollBack(page);
    await page.locator("#runs-h").evaluate((el) => el.scrollIntoView());
    expect.soft(await scrolledTo(page), "after a jump to Evidence runs").toBe(0);
    await expect(page.locator("#runs-h")).toBeInViewport();
    expect(await pane.evaluate((el) => el.scrollTop), "the Tasks pane scrolled to it").toBeGreaterThan(0);
  });
});

test.describe("on a phone", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test("the page ends with the pane it shows, a long conversation with a running question or the Tasks pane", async ({ signedIn: page }) => {
    await serveRunningQuestion(page);
    await page.locator(`#chat-list [data-conversation="${CONVERSATION}"] .chat-item-open`).click();
    const feed = page.locator("#ask-feed");
    await expect(feed.locator(".ask-turn")).toHaveCount(TURNS + 1);
    await expect(feed.locator(".ask-heard"), "the running question's status, for a screen reader").toHaveCount(1);
    expect(await feed.evaluate((el) => el.scrollHeight), "the conversation is longer than the page").toBeGreaterThan(1800);
    expect(Math.abs(await pastTheEnd(page, "#main")), "px from the conversation's end to the page's").toBeLessThanOrEqual(1);

    await page.locator("#tasks-pane-tab").click();
    await expect(page.locator("#tasks-pane")).toBeVisible();
    expect(Math.abs(await pastTheEnd(page, "#tasks-pane")), "px from the Tasks pane's end to the page's").toBeLessThanOrEqual(1);
  });
});
