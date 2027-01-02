// How far the page itself scrolls (#3694). Each pane scrolls in itself, so on a wide window the
// page never scrolls, and on a phone it ends with the pane it shows. Text only a screen reader
// hears (.visually-hidden in ui/app.css) is positioned: in a pane that isn't, it escapes the
// pane's scrolling and stretches the page past the panes, into blank space. Both tests put such
// text far down a pane: the Tasks pane's status lines after its long lists, and the status line of
// a question still running at the end of a long conversation.
//
// And that it stays where it is behind a modal dialog (#4551), in a window where the page itself
// scrolls (1180 px or less), with a page made long and scrolled down before the dialog opens.
import { test, expect } from "../ux/fixtures.mjs";
import { PAGED, servePages } from "../ux/pages.mjs";
import { call } from "../ux/standin-setup.mjs";
import { READ, drawn, expectPlaceKept, look, openPlans, planTasks, readInTheMiddle, send, sendAndRead } from "../ux/tasks-place.mjs";

// Playwright hides the scrollbars of a headless browser, and hidden ones take no space: a page
// that moves as its scrollbar goes would look still.
test.use({ launchOptions: { ignoreDefaultArgs: ["--hide-scrollbars"] } });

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

  test("the page never scrolls behind a long Tasks pane, by the wheel, a key or a jump to a section", async ({ signedIn: page, agent }) => {
    await servePages(page);
    const pane = page.locator("#tasks-pane");
    // The runs are read as their section comes into view (#3182). Until the tasks above it are
    // drawn it is in view already, and they would push it out again after the scroll.
    await expect(page.locator(`#plan-graph-btn-${agent.plans.running}`)).toBeVisible();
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

// Reading in the middle of 60 plans while the boss sends news (#5173): the card in view stays at
// its height, and the focus, the selection and what was opened stay, whatever came.
test.describe("in the middle of Tasks", () => {
  test.use({ viewport: { width: 1440, height: 900 } });
  const NOTICE = { type: "collection", collection: "state", changes: [] };

  test("a state notice that changes nothing leaves the clicked disclosure its focus and moves nothing", async ({ page, agent }) => {
    const boss = await openPlans(page, agent);
    const was = await readInTheMiddle(page);
    expect(was.scrolled, "the reader is far down the list").toBeGreaterThan(2000);
    await sendAndRead(page, boss, NOTICE);
    const now = await look(page);
    console.log(`state notice: scrolled ${was.scrolled} -> ${now.scrolled}, focus on ${now.focus}, `
      + `${Object.keys(now.made).length} cards made, ${now.replaced.length} replaced`);
    expectPlaceKept(was, now, "after the notice");
    // The keyboard goes on from there: Enter folds the disclosure again.
    await page.keyboard.press("Enter");
    await expect(page.locator(`#plan-${READ} .plan-overlaps-details`)).not.toHaveAttribute("open");
  });

  test("an event of each collection and a state read leave the place as it was", async ({ page, agent }) => {
    // Seven updates on a page of 60 plans, each waited for at most 15 s (drawn).
    test.setTimeout(240000);
    const boss = await openPlans(page, agent);
    const was = await readInTheMiddle(page);
    for (const collection of ["state", "inbox", "feed", "standin-log", "standin-queue", "standin-digest"]) {
      await send(page, { type: "collection", collection, changes: [] });
      await drawn(page, `a ${collection} event`);
      expectPlaceKept(was, await look(page), `after a ${collection} event`);
    }
    const reads = boss.reads;
    await page.evaluate(() => loadState());
    await drawn(page, "a state read");
    expect(boss.reads).toBeGreaterThan(reads);
    expectPlaceKept(was, await look(page), "after a state read");
  });

  test("Tasks drawn whole keeps each card that says the same", async ({ page, agent }) => {
    await openPlans(page, agent);
    const was = await readInTheMiddle(page);
    await page.evaluate(() => renderTasks());
    await drawn(page, "a whole draw");
    // Each card is made to see what it says; none takes the place of the one on the page.
    expectPlaceKept(was, { ...await look(page), made: {} }, "after a whole draw");
  });

  for (const { what, change, changed } of [
    { what: "comes", changed: 51999, change: (boss) => boss.tasks.push(...planTasks(51999, boss.now)) },
    { what: "goes", changed: 51789, change: (boss) => { boss.tasks = boss.tasks.filter((t) => t.plan !== 51789); } },
    {
      what: "grows", changed: 51788,
      change: (boss) => {
        const grown = planTasks(51788, boss.now, "It reads each file of the sign-in page in turn. ".repeat(30));
        boss.tasks = boss.tasks.map((t) => grown.find((g) => g.id === t.id) ?? t);
      },
    },
  ]) {
    test(`a card above that ${what} moves nothing in view`, async ({ page, agent }) => {
      const boss = await openPlans(page, agent);
      const was = await readInTheMiddle(page);
      const height = () => page.locator("#task-list").evaluate((list) => list.getBoundingClientRect().height);
      const tall = await height();
      change(boss);
      await sendAndRead(page, boss, NOTICE);
      const now = await look(page);
      console.log(`a card above ${what}: the list ${tall} -> ${await height()} px, the card in view moved ${now.offset - was.offset} px`);
      expect(await height(), "the list's height changed above the reader").not.toBe(tall);
      expectPlaceKept(was, now, `a card above ${what}`, [changed]);
    });
  }

  test("a card that is drawn again gives the focus to the same disclosure, never to the page", async ({ page, agent }) => {
    const boss = await openPlans(page, agent);
    const was = await readInTheMiddle(page);
    const next = planTasks(READ, boss.now, "Running the checks");
    boss.tasks = boss.tasks.map((t) => next.find((n) => n.id === t.id) ?? t);
    await sendAndRead(page, boss, NOTICE);
    const shared = page.locator(`#plan-${READ} summary`, { hasText: "View shared files" });
    await expect(shared).toBeFocused();
    expect(Math.abs(Math.round((await look(page)).offset - was.offset)), "px the card in view moved").toBe(0);
    // Without its overlap the disclosure is gone: the focus goes to the card's heading.
    boss.tasks = boss.tasks.map((t) => (t.plan === READ ? { ...t, paused: undefined } : t));
    await sendAndRead(page, boss, NOTICE);
    await expect(page.locator(`#plan-${READ} .task-title`).first()).toBeFocused();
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

test.describe("behind a modal dialog", () => {
  test.use({ viewport: { width: 961, height: 600 } });

  const WORKER = "scroll-tester";
  /** A point left of every dialog here, and of the page's own panes once it is made long. */
  const EDGE = { x: 8, y: 8 };
  /** Where a swipe up starts, below it. */
  const SWIPE = { x: 8, y: 450 };
  const KEYS = ["PageDown", "PageUp", "End", "Home"];

  /** Lists a digital worker of the test's own: the test agent has none. */
  async function serveWorker(page) {
    await page.route((url) => url.pathname === "/api/workers", async (route) => {
      if (route.request().method() !== "GET") return route.fallback();
      const response = await route.fetch();
      const worker = {
        name: WORKER, id: null, role: "test engineer", providers: [], models: {}, folders: [], folder_shares: [],
        mcp: [], mcp_gone: [], workiq: false, skills: [], skills_gone: [],
        memory: { context: [], lessons: null, retention_days: null }, squads: [], start_with_owner: false,
        paused: false, release: null, process: { state: "off" }, online: false, data_folder: "/data",
      };
      return route.fulfill({ response, json: { ...await response.json(), can_own: true, workers: [worker] } });
    });
    await page.reload();
    await expect(page.locator("#me-name")).toHaveText("boss");
  }

  /** Each dialog: `ready` shows its opener and returns it; `title`, `content` (in what scrolls),
   * `field` and `cancel` are parts of it. `needsLock`: whether to check that the wheel or a swipe
   * over its backdrop scrolls the page without the lock (expectScrollsUnlocked). Both dialogs are
   * `overflow: hidden` with a body that scrolls, and as they are, neither lets it: the worker's is
   * made to scroll in itself for that check, and for the handler's only expectLocked shows the
   * lock is on. */
  const WORKER_DIALOG = {
    name: "Edit… of a digital worker", id: "worker-dialog", title: "#worker-h", content: 'label[for="worker-role"]',
    field: "#worker-role", cancel: "#worker-cancel", needsLock: true,
    async ready(page) {
      await serveWorker(page);
      await page.evaluate(() => { location.hash = "#settings/workers"; });
      return page.locator(`#worker-edit-${WORKER}`);
    },
  };
  const HANDLER_DIALOG = {
    name: "Change… of an inbox handler", id: "inbox-handler-dialog", title: "#inbox-handler-h", content: "#inbox-handler-kind-h",
    field: "#inbox-handler-about", cancel: "#inbox-handler-cancel", needsLock: false,
    async ready(page) {
      await page.evaluate(() => { location.hash = "#settings/inbox"; });
      await expect(page.locator("#inbox-handlers .inbox-handler")).toHaveCount(2);
      return page.locator('#inbox-handlers [data-handler="review"] [data-handler-change]');
    },
  };

  /** How many frames in a row nothing moves in before it counts as still: far more than the one
   * or two in which a scroll begins to show, once its input was heard. */
  const STILL_FRAMES = 10;

  /** How far the page of `root`, its html element, has scrolled, and what is in its open dialogs
   * in all, once nothing moved for STILL_FRAMES frames it rendered. Counted in frames, not in
   * time, so a slow machine waits longer. */
  const still = (root) => root.evaluate((html, frames) => new Promise((resolve) => {
    const look = () => ({
      page: window.scrollY,
      dialog: [...document.querySelectorAll("dialog[open], dialog[open] *")].reduce((sum, el) => sum + el.scrollTop, 0),
    });
    let last = look();
    let left = frames;
    const frame = () => {
      const now = look();
      left = now.page === last.page && now.dialog === last.dialog ? left - 1 : frames;
      last = now;
      if (left > 0) requestAnimationFrame(frame);
      else resolve(now);
    };
    requestAnimationFrame(frame);
  }), STILL_FRAMES);

  const settled = (page) => still(page.locator("html"));

  /** Does `act`, and returns once the page of `root`, its html element, heard an event of one of
   * `types` from it: what `still` then sees has the input behind it. */
  async function heard(root, types, act) {
    await root.evaluate(async (html, names) => {
      window.inputHeard = new Promise((resolve) => {
        for (const name of names) window.addEventListener(name, () => resolve(), { capture: true, passive: true, once: true });
      });
      // The browser's compositor sends the page a wheel or a touch only once it knows of the
      // listener, which it learns with a frame: the first of these two.
      for (let i = 0; i < 2; i += 1) await new Promise((resolve) => { requestAnimationFrame(resolve); });
    }, types);
    await act();
    await root.evaluate(() => window.inputHeard);
  }

  /** Makes the page long, with a margin of its own at its left, and scrolls it to have `opener` in
   * the middle of the window. Returns how far it scrolled. */
  async function scrollDownTo(page, opener) {
    await expect(opener).toBeVisible();
    await page.evaluate(() => {
      Object.assign(document.body.style, {
        paddingTop: "800px", paddingBottom: "2000px", paddingLeft: "40px", paddingRight: "40px",
      });
    });
    await settled(page);
    await opener.evaluate((el) => el.scrollIntoView({ block: "center" }));
    const { page: at } = await settled(page);
    expect(at, "the page is scrolled down").toBeGreaterThan(300);
    const left = await page.evaluate(() => document.scrollingElement.scrollHeight - window.innerHeight - window.scrollY);
    expect(left, "the page has room to scroll further").toBeGreaterThan(600);
    return at;
  }

  async function wheelAtEdge(page) {
    await page.mouse.move(EDGE.x, EDGE.y);
    await heard(page.locator("html"), ["wheel"], () => page.mouse.wheel(0, 300));
  }

  /** Swipes a finger 300 px up from `SWIPE`. Only touch events do: Input.synthesizeScrollGesture
   * scrolls nothing here, even with no dialog open. */
  async function swipeAtEdge(page) {
    const cdp = await page.context().newCDPSession(page);
    const touch = (type, ...touchPoints) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints });
    await heard(page.locator("html"), ["touchend", "touchcancel"], async () => {
      await touch("touchStart", SWIPE);
      for (let up = 20; up <= 300; up += 20) await touch("touchMove", { x: SWIPE.x, y: SWIPE.y - up });
      await touch("touchEnd");
    });
    await cdp.detach();
  }

  /** Checks that `point` is on the backdrop of dialog `id`, the topmost. */
  async function expectBackdropAt(page, id, point) {
    const hit = await page.evaluate(({ x, y }) => {
      const dialog = document.elementFromPoint(x, y)?.closest("dialog");
      return { id: dialog?.id, inside: dialog?.getBoundingClientRect().left <= x };
    }, point);
    expect(hit, "the pointer is over the dialog's backdrop, not the dialog").toEqual({ id, inside: false });
  }

  /** Turns the wheel over the backdrop of dialog `id`, the topmost. */
  async function wheelOverBackdrop(page, id) {
    await expectBackdropAt(page, id, EDGE);
    await wheelAtEdge(page);
  }

  /** Checks whether the page is locked, as `html:has(dialog:modal)` in ui/app.css has it: fails
   * without that rule, whatever the dialog's own style does with a wheel or a swipe. */
  async function expectLocked(page, locked) {
    const overflow = await page.evaluate(() => getComputedStyle(document.documentElement).overflowY);
    expect(overflow === "hidden", `the page is locked (its overflow is ${overflow})`).toBe(locked);
  }

  /** Turns the lock off and has dialog `id` scroll in itself, as a dialog does by default in
   * ui/app.css, and checks that `move` then scrolls the page from `at`: such a dialog needs the
   * lock to keep the page still. Then puts all of it back. */
  async function expectScrollsUnlocked(page, id, at, move) {
    const box = page.locator(`#${id}`);
    await box.evaluate((el) => {
      el.style.setProperty("display", "block", "important");
      el.style.setProperty("overflow", "auto", "important");
      document.documentElement.style.setProperty("overflow", "visible", "important");
    });
    await move();
    await expect.poll(() => page.evaluate(() => window.scrollY), "the page scrolls without the lock").toBeGreaterThan(at);
    await settled(page);
    await box.evaluate((el, y) => {
      el.style.removeProperty("display");
      el.style.removeProperty("overflow");
      document.documentElement.style.removeProperty("overflow");
      window.scrollTo(0, y);
    }, at);
    expect((await settled(page)).page, "back where it was").toBe(at);
  }

  /** The wheel over the page, with no modal dialog open, scrolls it from `at`. */
  async function expectPageScrolls(page, at) {
    await wheelAtEdge(page);
    await expect.poll(() => page.evaluate(() => window.scrollY), "the wheel scrolls the page").toBeGreaterThan(at);
  }

  for (const dialog of [WORKER_DIALOG, HANDLER_DIALOG]) {
    test(`the page stays where it is behind ${dialog.name}, by the wheel or a key, and scrolls again once it closes`, async ({ signedIn: page }) => {
      const opener = await dialog.ready(page);
      const at = await scrollDownTo(page, opener);
      const box = page.locator(`#${dialog.id}`);
      await expectLocked(page, false);
      await opener.click();
      await expect(box).toBeVisible();
      await expectLocked(page, true);
      expect((await settled(page)).page, "once the dialog opened").toBe(at);

      await wheelOverBackdrop(page, dialog.id);
      expect((await settled(page)).page, "after the wheel over the backdrop").toBe(at);

      await box.locator(dialog.content).hover();
      const before = await settled(page);
      await heard(page.locator("html"), ["wheel"], () => page.mouse.wheel(0, 150));
      const after = await settled(page);
      expect(after.dialog, "the wheel over the dialog's content scrolls it").toBeGreaterThan(before.dialog);
      expect(after.page, "after the wheel over the dialog's content").toBe(at);

      // From a field, from a button, and after a click on text, which leaves the focus nowhere.
      const from = {
        "a field": () => box.locator(dialog.field).focus(),
        "a button": () => box.locator(dialog.cancel).focus(),
        "the title": () => box.locator(dialog.title).click(),
      };
      for (const [where, go] of Object.entries(from)) {
        await go();
        for (const key of KEYS) {
          await heard(page.locator("html"), ["keydown"], () => page.keyboard.press(key));
          expect((await settled(page)).page, `after ${key} from ${where}`).toBe(at);
        }
      }

      if (dialog.needsLock) await expectScrollsUnlocked(page, dialog.id, at, () => wheelOverBackdrop(page, dialog.id));

      await box.locator(dialog.cancel).click();
      await expect(box).toBeHidden();
      await expectLocked(page, false);
      expect((await settled(page)).page, "once the dialog closed").toBe(at);
      await expectPageScrolls(page, at);
    });
  }

  test.describe("on a touch screen", () => {
    test.use({ hasTouch: true });

    for (const dialog of [WORKER_DIALOG, HANDLER_DIALOG]) {
      test(`a swipe over the backdrop of ${dialog.name} leaves the page where it is`, async ({ signedIn: page }) => {
        const opener = await dialog.ready(page);
        const at = await scrollDownTo(page, opener);
        await opener.click();
        await expect(page.locator(`#${dialog.id}`)).toBeVisible();
        await expectLocked(page, true);
        const swipe = async () => {
          await expectBackdropAt(page, dialog.id, SWIPE);
          await swipeAtEdge(page);
        };
        await swipe();
        expect((await settled(page)).page, "after a swipe over the backdrop").toBe(at);
        if (dialog.needsLock) await expectScrollsUnlocked(page, dialog.id, at, swipe);

        await page.locator(dialog.cancel).click();
        await expect(page.locator(`#${dialog.id}`)).toBeHidden();
        await swipeAtEdge(page);
        await expect.poll(() => page.evaluate(() => window.scrollY), "a swipe scrolls the page").toBeGreaterThan(at);
      });
    }
  });

  test("closing a dialog over another keeps the page where it is, and closing both lets it scroll", async ({ signedIn: page }) => {
    const opener = await WORKER_DIALOG.ready(page);
    const at = await scrollDownTo(page, opener);
    const outer = page.locator("#worker-dialog");
    const inner = page.locator("#confirm-dialog");
    await opener.click();
    await expect(outer).toBeVisible();
    await page.locator("#worker-role").fill("release manager");
    await page.keyboard.press("Escape");
    await expect(inner).toBeVisible();
    await wheelOverBackdrop(page, "confirm-dialog");
    expect((await settled(page)).page, "with both open").toBe(at);

    await page.locator("#confirm-cancel").click();
    await expect(inner).toBeHidden();
    await expect(outer).toBeVisible();
    await wheelOverBackdrop(page, "worker-dialog");
    expect((await settled(page)).page, "with the inner one closed").toBe(at);

    await page.locator("#worker-cancel").click();
    await page.locator("#confirm-ok").click();
    await expect(inner).toBeHidden();
    await expect(outer).toBeHidden();
    expect((await settled(page)).page, "with both closed").toBe(at);
    await expectPageScrolls(page, at);
  });

  /** Scrolls the page to have the top half of `opener` above the window, and clicks the part that
   * shows. Returns how far the page scrolled. */
  async function clickClipped(page, opener) {
    await scrollDownTo(page, opener);
    await opener.evaluate((el) => {
      const { top, height } = el.getBoundingClientRect();
      window.scrollBy(0, top + height / 2);
    });
    const { page: at } = await settled(page);
    const { x, y, width, height } = await opener.boundingBox();
    expect(y, "the opener's top is above the window").toBeLessThan(0);
    expect(y + height, "the opener's bottom shows").toBeGreaterThan(4);

    // By the mouse, on the part that shows: opener.click() would scroll all of it into view first.
    await page.mouse.click(x + width / 2, (y + height) / 2);
    return at;
  }

  test("a partly clipped Change… of an inbox handler, drawn again as Save closes its dialog, has the focus, and the page never moves", async ({ signedIn: page, agent }) => {
    // Saved as it is, by a route: the agent's own handler stays as the other tests have it.
    const handlers = await call(agent, "GET", "/api/inbox/actions");
    const handler = handlers.handlers.find((h) => h.kind === "review");
    await page.route((url) => url.pathname === "/api/inbox/actions/review", (route) => {
      if (route.request().method() !== "PUT") return route.fallback();
      return route.fulfill({ json: { handler, handlers, notice: null } });
    });
    const opener = await HANDLER_DIALOG.ready(page);
    const at = await clickClipped(page, opener);
    const box = page.locator("#inbox-handler-dialog");
    await expect(box).toBeVisible();
    expect((await settled(page)).page, "once the dialog opened").toBe(at);
    const clicked = await opener.elementHandle();
    await box.locator("#inbox-handler-save").click();
    await expect(box).toBeHidden();
    expect(await clicked.evaluate((el) => el.isConnected), "the button clicked was drawn again").toBe(false);
    await expect(opener).toBeFocused();
    expect((await settled(page)).page, "once Save closed the dialog").toBe(at);
  });

  test("a partly clipped opener has the focus again once its dialog closes, and the page never moves", async ({ signedIn: page }) => {
    const opener = await WORKER_DIALOG.ready(page);
    const at = await clickClipped(page, opener);
    const box = page.locator("#worker-dialog");
    await expect(box).toBeVisible();
    expect((await settled(page)).page, "once the dialog opened").toBe(at);
    await box.locator(WORKER_DIALOG.cancel).click();
    await expect(box).toBeHidden();
    await expect(opener).toBeFocused();
    expect((await settled(page)).page, "once the dialog closed").toBe(at);
  });

  test("what sticks to the window or is fixed in it stays put as a dialog opens and closes on a scrolled page", async ({ signedIn: page }) => {
    const opener = await WORKER_DIALOG.ready(page);
    // The page's own: the update banner sticks to the window's top, a toast is fixed at its bottom.
    // Put there by hand, as toast() takes its own away after a few seconds.
    await page.evaluate(() => {
      document.querySelector("#update-message").textContent = "Proofkin was updated.";
      document.querySelector("#update-banner").hidden = false;
      const toast = document.createElement("div");
      toast.className = "toast";
      toast.textContent = "Saved";
      document.querySelector("#toasts").append(toast);
    });
    await scrollDownTo(page, opener);
    await opener.evaluate((el) => window.scrollBy(0, el.getBoundingClientRect().top - 150));
    const { page: at } = await settled(page);
    const bounds = () => page.evaluate(() => Object.fromEntries(["#update-banner", "#toasts .toast"].map((selector) => {
      const { x, y, width, height } = document.querySelector(selector).getBoundingClientRect();
      return [selector, { x, y, width, height }];
    })));
    const before = await bounds();
    // The top bar follows the banner: with its top above the window, so would the banner be.
    expect(await page.locator(".topbar").evaluate((el) => el.getBoundingClientRect().top), "the page scrolled past the banner's own place").toBeLessThan(0);
    expect(before["#update-banner"].y, "the banner is stuck to the window's top").toBe(0);
    await expect(page.locator("#toasts .toast")).toBeInViewport({ ratio: 1 });

    await opener.click();
    await expect(page.locator("#worker-dialog")).toBeVisible();
    expect((await settled(page)).page, "once the dialog opened").toBe(at);
    expect(await bounds(), "with the dialog open").toEqual(before);
    await page.locator("#worker-cancel").click();
    await expect(page.locator("#worker-dialog")).toBeHidden();
    expect((await settled(page)).page, "once the dialog closed").toBe(at);
    expect(await bounds(), "with the dialog closed").toEqual(before);
  });

  test("an open menu, which isn't a modal dialog, leaves the page free to scroll", async ({ signedIn: page }) => {
    await WORKER_DIALOG.ready(page);
    const more = page.locator(`#worker-more-${WORKER}`);
    await scrollDownTo(page, more);
    await more.click();
    await expect(page.locator(".menu-pop:popover-open")).toBeVisible();
    await expectPageScrolls(page, (await settled(page)).page);
  });

  // The Documents reader is a page of its own, in a frame or a tab (ui/docs-reader.css), and
  // scrolls when it is 640 px wide or less.
  test("the Documents reader's page stays where it is behind a diagram's large view, and scrolls again once it closes", async ({ signedIn: page }) => {
    await page.setViewportSize({ width: 600, height: 800 });
    await page.waitForFunction(() => typeof github !== "undefined" && (github?.repos?.length ?? 0) > 0);
    await page.locator("#docs-open").click();
    await page.locator("#docs-source").selectOption("repo");
    await expect(page.locator("#docs-repo")).toHaveValue("app");
    await page.locator("#docs-submit").click();
    const reader = page.frameLocator("#docs-frame");
    await reader.locator('.doc-link[data-path$="docs/architecture.md"]').click();
    const opener = reader.getByRole("button", { name: "Open large" });
    await expect(opener).toBeEnabled();
    const root = reader.locator("html");
    await root.evaluate(() => {
      Object.assign(document.body.style, { height: "auto", paddingTop: "400px", paddingBottom: "2000px" });
    });
    await opener.evaluate((el) => el.scrollIntoView({ block: "center" }));
    const look = () => root.evaluate(() => ({ at: window.scrollY, width: document.body.clientWidth }));
    const before = await look();
    expect(before.at, "the reader is scrolled down").toBeGreaterThan(100);

    await opener.click();
    const large = reader.locator(".diagram-dialog");
    await expect(large).toBeVisible();
    const frame = await page.locator("#docs-frame").boundingBox();
    expect((await large.boundingBox()).x, "the pointer is left of the large view").toBeGreaterThan(frame.x + EDGE.x);
    const wheel = async () => {
      await page.mouse.move(frame.x + EDGE.x, frame.y + frame.height / 2);
      await heard(root, ["wheel"], () => page.mouse.wheel(0, 300));
    };
    await wheel();
    await still(root);
    expect(await look(), "after the wheel over the backdrop").toEqual(before);

    await root.evaluate((el) => el.style.setProperty("overflow", "visible", "important"));
    await wheel();
    await expect.poll(async () => (await look()).at, "the reader scrolls without the lock").toBeGreaterThan(before.at);
    await still(root);
    await root.evaluate((el, y) => {
      el.style.removeProperty("overflow");
      window.scrollTo(0, y);
    }, before.at);

    await large.getByRole("button", { name: "Close" }).click();
    await expect(large).toBeHidden();
    expect(await look(), "once the large view closed").toEqual(before);
    await wheel();
    await expect.poll(async () => (await look()).at, "the wheel scrolls the reader").toBeGreaterThan(before.at);
  });

  // `scrolls`: whether the page is taller than its window, so its scrollbar shows.
  for (const { name, width, height, scrolls } of [
    { name: "a page that scrolls", width: 961, height: 600, scrolls: true },
    { name: "a page shorter than its window", width: 961, height: 3000, scrolls: false },
    { name: "a wide window, where the page never scrolls", width: 1440, height: 900, scrolls: false },
  ]) {
    test(`opening a dialog moves nothing on ${name}`, async ({ signedIn: page }) => {
      await page.setViewportSize({ width, height });
      const opener = await WORKER_DIALOG.ready(page);
      await expect(opener).toBeVisible();
      // The body's width: html.clientWidth leaves out a scrollbar, but not the space kept for one.
      const layout = () => page.evaluate(() => ({
        width: document.body.clientWidth,
        parts: [".topbar .brand", ".topbar .theme-switch", ".settings-top"].map((selector) => {
          const { left, top, width: wide } = document.querySelector(selector).getBoundingClientRect();
          return { selector, left, top, width: wide };
        }),
      }));
      // The list is drawn again as the page's first reads and its peers' updates come in, and
      // scrollIntoViewIfNeeded fails on a button replaced meanwhile: then the new one is tried.
      await expect(() => opener.scrollIntoViewIfNeeded({ timeout: 5_000 })).toPass({ timeout: 15_000 });
      await settled(page);
      expect(await page.evaluate(() => document.scrollingElement.scrollHeight > window.innerHeight), "the page scrolls").toBe(scrolls);
      const before = await layout();
      if (scrolls) expect(before.width, "the page's scrollbar takes space").toBeLessThan(width);
      await opener.click();
      await expect(page.locator("#worker-dialog")).toBeVisible();
      await settled(page);
      expect(await layout(), "with the dialog open").toEqual(before);
      await page.locator("#worker-cancel").click();
      await expect(page.locator("#worker-dialog")).toBeHidden();
      expect(await layout(), "with the dialog closed").toEqual(before);
    });
  }
});
