// The page's connections to the agent (issue #2020). A browser keeps at most 6 HTTP/1.1
// connections to one host, shared by every tab of a browser context (Chromium's limit), and a
// live stream holds one for as long as it is open. Each tab of the web UI holds at most one
// stream, /api/events (the private chat's events come on it), and a hidden tab holds none: it
// closes its stream and, shown again, opens it and reads again what it shows. A request that
// hasn't answered within 15 s is cancelled, and the page says why.
//
// Headless Chromium shows every page of a context, so a test hides a tab the way the page reads
// it: document.visibilityState, and the visibilitychange event.
import { test, expect } from "../ux/fixtures.mjs";

test.use({ viewport: { width: 1440, height: 900 } });

/** A save that completes waits for less than the page's own limit (15 s) to answer. */
const SAVE_WAIT = 12000;
const WAITING = "The browser is waiting for a free connection to Proofkin; close other Proofkin tabs and try again.";

/** In each page (an init script): the live streams it has opened, so a test can count those
 * still open, and which it ever opened. */
function watchStreams() {
  const Native = window.EventSource;
  const opened = [];
  window.EventSource = class extends Native {
    constructor(...args) {
      super(...args);
      opened.push(this);
    }
  };
  window.__streams = () => ({
    open: opened.filter((s) => s.readyState !== Native.CLOSED).map((s) => new URL(s.url).pathname),
    ever: opened.map((s) => new URL(s.url).pathname),
  });
}

/** Shows or hides the tab, as the page reads it. */
async function setShown(page, shown) {
  await page.evaluate((visible) => {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => (visible ? "visible" : "hidden") });
    Object.defineProperty(document, "hidden", { configurable: true, get: () => !visible });
    document.dispatchEvent(new Event("visibilitychange"));
  }, shown);
}

const openStreams = async (page) => (await page.evaluate(() => window.__streams())).open;

/** Calls the agent's API as the test, not as a tab: it uses none of the browser's connections. */
async function call(agent, method, route, body) {
  const res = await fetch(`${agent.origin}${route}`, {
    method,
    headers: { Authorization: `Bearer ${agent.token}`, ...(body ? { "Content-Type": "application/json" } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  const json = await res.json().catch(() => null);
  if (!res.ok) throw new Error(`${method} ${route}: ${res.status} ${json?.error ?? ""}`);
  return json;
}

async function addSkill(agent, name) {
  await call(agent, "POST", "/api/skills", {
    name, text: `---\nname: ${name}\ndescription: Steps to check a page's connections.\n---\n\nOpen the page and check it.\n`,
  });
}

/** Opens the page signed in, in a tab of `context`. */
async function openTab(context, agent) {
  const page = await context.newPage();
  await page.goto(agent.link, { timeout: SAVE_WAIT });
  await expect(page.locator("#me-name")).toHaveText("boss", { timeout: SAVE_WAIT });
  return page;
}

/** Opens skill `name` from the Knowledge panel's Skills, as a person does. */
async function openSkill(page, name) {
  const tab = page.locator("#tasks-pane-tab");
  if (await tab.isVisible()) await tab.click();
  const toggle = page.locator("#tasks-pane .pane-toggle");
  if ((await toggle.isVisible()) && (await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
  const skills = page.locator(".skills-box");
  // Its own summary: its toolbar's More filters is a summary too (#2500).
  if (!(await skills.evaluate((box) => box.open))) await skills.locator("#skills-summary").click();
  // Its button is named by what it shows, the skill's name first (#2083, WCAG 2.5.3).
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const title = new RegExp(`^${escaped}$`);
  await page.locator("#skill-list .run-open").filter({ has: page.locator(".task-title", { hasText: title }) }).click();
  await expect(page.locator("#run-dialog")).toBeVisible();
  await expect(page.locator("#run-sharing-save")).toBeVisible();
}

/** Picks a scope other than the one saved in the open skill's sharing form, and returns it. */
async function pickOtherScope(page) {
  const scope = (value) => page.locator(`#run-sharing input[name="run-sharing-scope"]${value}`);
  const next = (await scope(":checked").getAttribute("value")) === "private" ? "any" : "private";
  await scope(`[value="${next}"]`).check();
  return next;
}

/** Changes skill `name`'s sharing in its dialog and saves it: the save completes, and the agent
 * has the scope it saved. */
async function saveSharing(page, agent, name) {
  await openSkill(page, name);
  const next = await pickOtherScope(page);
  const save = page.locator("#run-sharing-save");
  await save.click();
  await expect(page.locator("#run-sharing-now")).toContainText(next === "private" ? "Private to you" : "Shared with any peer", { timeout: SAVE_WAIT });
  await expect(save).toHaveText("Save sharing");
  await expect(page.locator("#run-sharing-error")).toHaveText("");
  expect((await call(agent, "GET", `/api/skills/${name}`)).sharing.scope).toBe(next);
  await page.keyboard.press("Escape");
  await expect(page.locator("#run-dialog")).toBeHidden();
}

test.describe("connections to the agent", () => {
  test("five tabs in one browser save in every tab, one shown or all shown, each with one stream at most", async ({ browser, agent, pageErrors }) => {
    const skill = "five-tabs-check";
    await addSkill(agent, skill);
    const context = pageErrors.watch(await browser.newContext());
    await context.addInitScript(watchStreams);
    try {
      // One tab shown at a time, as in one window: each new tab is shown, the others hidden.
      const tabs = [];
      for (let i = 0; i < 5; i++) {
        for (const other of tabs) await setShown(other, false);
        tabs.push(await openTab(context, agent));
      }
      for (const [i, page] of tabs.entries()) {
        for (const [j, other] of tabs.entries()) if (j !== i) await setShown(other, false);
        await setShown(page, true);
        for (const [j, other] of tabs.entries()) {
          await expect.poll(() => openStreams(other), { message: `tab ${j + 1} while tab ${i + 1} is shown` })
            .toEqual(j === i ? ["/api/events"] : []);
        }
        await saveSharing(page, agent, skill);
      }

      // All five shown, as five windows side by side: one stream each, and a save still goes.
      for (const page of tabs) await setShown(page, true);
      for (const [i, page] of tabs.entries()) {
        await expect.poll(() => openStreams(page), { message: `tab ${i + 1}, all shown` }).toEqual(["/api/events"]);
      }
      for (const page of tabs) await saveSharing(page, agent, skill);
      for (const [i, page] of tabs.entries()) {
        const { open, ever } = await page.evaluate(() => window.__streams());
        expect(open, `tab ${i + 1}'s open streams`).toEqual(["/api/events"]);
        expect(ever.filter((path) => path !== "/api/events"), `tab ${i + 1} opened no other stream`).toEqual([]);
      }
    } finally {
      await context.close();
    }
  });

  test("a hidden tab closes its stream, and shown again shows what changed meanwhile, in the open chat too", async ({ browser, agent, pageErrors }) => {
    const context = pageErrors.watch(await browser.newContext());
    await context.addInitScript(watchStreams);
    try {
      const page = await openTab(context, agent);
      const conversation = agent.conversations.private;
      await page.locator(`#chat-list [data-conversation="${conversation}"] .chat-item-open`).click();
      const feed = page.locator("#private-feed");
      await expect(feed).toBeVisible();
      await expect(feed).toContainText("Can you review the session store after lunch?");
      await expect.poll(() => openStreams(page)).toEqual(["/api/events"]);
      // The Skills list is read once it is in view (#3182): the tab shows it before it's hidden.
      const toggle = page.locator("#tasks-pane .pane-toggle");
      if ((await toggle.isVisible()) && (await toggle.getAttribute("aria-expanded")) === "false") await toggle.click();
      await page.locator("#skills-box").scrollIntoViewIfNeeded();
      await expect(page.locator("#skills-summary")).toHaveText(/^Skills \(\d+\)$/);
      await expect(feed).toBeVisible();

      await setShown(page, false);
      await expect.poll(() => openStreams(page), { message: "a hidden tab's streams" }).toEqual([]);

      // Made while the tab is hidden: a message in the open chat, and a skill.
      const { peers } = await call(agent, "GET", "/api/state");
      const builderTwo = peers.find((p) => p.name === "builder-two").id;
      const text = "The session store looks good, merging it after the demo.";
      const sent = await call(agent, "POST", "/api/private-chat", { text, recipients: [builderTwo] });
      expect(sent.item.conversation).toBe(conversation);
      const skill = "made-while-hidden";
      await addSkill(agent, skill);
      // A hidden tab hears of neither: it holds no stream.
      await page.waitForTimeout(1500);
      await expect(feed).not.toContainText(text);
      await expect(page.locator("#skill-list")).not.toContainText(skill);

      await setShown(page, true);
      await expect.poll(() => openStreams(page)).toEqual(["/api/events"]);
      await expect(feed).toContainText(text);
      await expect(page.locator("#skill-list")).toContainText(skill);
      expect((await page.evaluate(() => window.__streams())).ever.filter((path) => path !== "/api/events")).toEqual([]);
    } finally {
      await context.close();
    }
  });

  test("a request held back past 15 s gives its button back and says why", async ({ browser, agent, pageErrors }) => {
    const skill = "held-back-check";
    await addSkill(agent, skill);
    const context = pageErrors.watch(await browser.newContext());
    try {
      const page = await context.newPage();
      // The page's timers run on a clock the test moves on: 15 s pass at once.
      await page.clock.install();
      await page.goto(agent.link);
      await expect(page.locator("#me-name")).toHaveText("boss");
      await openSkill(page, skill);
      // The agent never answers the save, as when the browser holds it back.
      let held = null;
      await page.route(`**/api/scopes/skills/${skill}`, (route) => { held = route; });
      const failed = page.waitForEvent("requestfailed", (r) => r.url().includes(`/api/scopes/skills/${skill}`));
      const was = (await call(agent, "GET", `/api/skills/${skill}`)).sharing.scope;
      await pickOtherScope(page);
      // Paused, the page's clock moves only as the test moves it: the time the steps below take
      // (the click, waiting for the request to be held) doesn't bring its 15 s nearer.
      await page.clock.pauseAt(await page.evaluate(() => Date.now()) + 1000);
      const save = page.locator("#run-sharing-save");
      await save.click();
      await expect(save).toHaveText("Saving…");
      await expect.poll(() => held !== null).toBe(true);

      await page.clock.fastForward(14000);
      await expect(save).toHaveText("Saving…");
      await expect(save).toBeDisabled();
      await page.clock.fastForward(1500);
      await expect(page.locator("#run-sharing-error")).toHaveText(WAITING);
      await expect(save).toHaveText("Save sharing");
      await expect(save).toBeEnabled();
      // The request was cancelled, so the browser never sends it later.
      expect((await failed).failure()?.errorText).toMatch(/ABORTED|cancel/i);
      expect((await call(agent, "GET", `/api/skills/${skill}`)).sharing.scope).toBe(was);
    } finally {
      await context.close();
    }
  });
});
