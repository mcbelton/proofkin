// Where a reader is in Tasks, and whether an update moved it (#5173), for page-scroll.spec.mjs and
// live-data.spec.mjs: a page with 60 plans of this file's own, its stream wrapped so a test sends
// it events, and what it shows before and after them.
import { expect } from "@playwright/test";
import { watchLiveStream } from "./live-data.mjs";

export const PLANS = 60;
/** The plan the reader is at: the middle of the list. */
export const READ = 51730 + PLANS / 2;

/** Plan `id`'s two tasks: one done, whose prompt has a box that scrolls, and one running, with
 * the overlap whose View shared files has no name that reconcileFocusSelector knows. */
export function planTasks(id, now, progress = "Reading the code") {
  const step = (n, name, more) => ({
    id: id * 10 + n, plan: id, step: name, target: "builder-one:app", provider: "copilot", after: [],
    started_ms: now - 30 * 60e3, ...more,
  });
  const code = Array.from({ length: 60 }, (_, i) => `line ${i + 1} of plan ${id}`).join("\n");
  return [
    step(1, "prepare", { status: "done", finished_ms: now - 20 * 60e3, prompt: `Prepare it.\n\n\`\`\`\n${code}\n\`\`\`` }),
    step(2, "build", {
      status: "running", prompt: `Build part ${id}.`, progress: { phase: "running", text: progress },
      paused: { overlaps: [{ plan: 90000, message: "Plan 90000 changes the same files", files: ["src/login.rs"] }] },
    }),
  ];
}

/** Opens `agent`'s page with PLANS plans, every card drawn. Returns what the boss's next state
 * reads answer, for a test to change: its `tasks`, other `fields`, and `reads`, how many it
 * answered. Each answer is whole and newer than the last. */
export async function openPlans(page, agent) {
  const now = Date.now();
  const boss = { now, tasks: [], fields: {}, reads: 0 };
  for (let i = 0; i < PLANS; i += 1) boss.tasks.push(...planTasks(51730 + i, now));
  await page.addInitScript(watchLiveStream);
  await page.route((url) => url.pathname === "/api/state", async (route) => {
    const url = new URL(route.request().url());
    url.searchParams.delete("since");
    const headers = { ...route.request().headers() };
    delete headers["if-none-match"];
    const response = await route.fetch({ url: url.href, headers });
    const json = await response.json();
    delete json.items;
    Object.assign(json, boss.fields, { full: true, tasks: boss.tasks, version: json.version + (boss.reads + 1) * 1e6 });
    boss.reads += 1;
    return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(json) });
  });
  await page.goto(agent.link);
  await expect(page.locator("#me-name")).toHaveText("boss");
  await expect(page.locator(`#plan-${51730 + PLANS - 1}`)).toBeVisible();
  await page.evaluate(() => {
    const more = () => document.querySelector("#task-group-running ~ .window-more:not([hidden])");
    while (more()) more().click();
  });
  await expect(page.locator("#task-group-running > [data-plan]")).toHaveCount(PLANS);
  return boss;
}

/** Puts the reader in the middle of the list, as someone at work there: plan READ's View shared
 * files opened with a click, which gives it the focus; its long prompt shown and scrolled; and
 * its title selected. Then marks every card, and counts from here on the cards made, and what the
 * Tasks pane's live regions say. */
export async function readInTheMiddle(page) {
  const card = page.locator(`#plan-${READ}`);
  await card.evaluate((node) => node.scrollIntoView({ block: "start" }));
  await card.getByRole("button", { name: "Show all" }).click();
  await card.locator("pre").first().evaluate((node) => { node.scrollTop = 120; });
  const shared = card.locator("summary", { hasText: "View shared files" });
  await shared.click();
  await expect(shared).toBeFocused();
  await page.evaluate((id) => {
    const title = document.querySelector(`#plan-${id} .task-title`);
    getSelection().selectAllChildren(title);
    const made = {};
    const draw = window.planNode;
    window.planNode = (plan, ...rest) => {
      made[plan] = (made[plan] ?? 0) + 1;
      return draw(plan, ...rest);
    };
    const said = [];
    const live = '[role="status"], [role="alert"], [aria-live]';
    new MutationObserver((changes) => {
      for (const { target } of changes) {
        const region = (target.nodeType === 1 ? target : target.parentElement)?.closest(live);
        if (region?.textContent.trim()) said.push(region.textContent.trim());
      }
    }).observe(document.querySelector("#tasks-pane"), { childList: true, subtree: true, characterData: true });
    const cards = new Map([...document.querySelectorAll("#task-list [data-plan]")].map((n) => [n.dataset.plan, n]));
    window.__place = { made, said, cards, focused: document.activeElement };
  }, READ);
  return look(page);
}

/** What the page shows now: how far the pane scrolled, the first card in view and its offset on
 * the screen, the focus, the selection, what is open, the inner scroll, the cards made since
 * readInTheMiddle, those no longer the same element, and what was said. */
export function look(page) {
  return page.evaluate((id) => {
    const pane = document.querySelector("#tasks-pane");
    const top = pane.querySelector(".pane-head").getBoundingClientRect().bottom;
    const cards = [...document.querySelectorAll("#task-list [data-plan]")];
    const first = cards.find((n) => n.getBoundingClientRect().bottom > top);
    const read = document.querySelector(`#plan-${id}`);
    const { made, said, cards: were, focused } = window.__place;
    const active = document.activeElement;
    return {
      scrolled: pane.scrollTop, first: first?.dataset.plan, offset: first?.getBoundingClientRect().top,
      offsetOfRead: read.getBoundingClientRect().top,
      focus: active === focused ? "the same control" : active.localName, selected: String(getSelection()),
      open: [...read.querySelectorAll("details[open] > summary")].map((s) => s.textContent),
      inner: read.querySelector("pre").scrollTop, made: { ...made }, said: [...said],
      replaced: cards.filter((n) => were.has(n.dataset.plan) && were.get(n.dataset.plan) !== n).map((n) => n.dataset.plan),
    };
  }, READ);
}

/** Brings the page `msg` on its stream. */
export async function send(page, msg) {
  expect(await page.evaluate((m) => window.__liveStream.send(m), msg), "the page's stream is open").toBe(true);
}

/** Brings the page `msg`, which makes it read the state, and waits for the draws after it. */
export async function sendAndRead(page, boss, msg) {
  const before = boss.reads;
  await send(page, msg);
  await expect.poll(() => boss.reads, "the page read the state").toBeGreaterThan(before);
  await drawn(page);
}

/** Once the page has nothing left to read or draw after `what`. Fails when that takes over 15 s,
 * with what is left: the reads of the load under way, the panes due and whether a frame is asked for;
 * `rendered` is whether two frames came after that. The page looks itself, at each frame: the trace
 * keeps a snapshot of all 60 plans for each call from here, and calls in a row held back the very
 * frames a draw waits for, while the agent's own events asked for more. */
export async function drawn(page, what = "a state notice") {
  const left = await page.evaluate((ms) => new Promise((resolve) => {
    const look = () => ({
      load: currentLoad() && [...currentLoad().reads.keys()], due: [...redraws().due], frame: Boolean(redraws().frame),
    });
    const late = setTimeout(() => resolve({ ...look(), rendered: false }), ms);
    const check = () => {
      const now = look();
      if (now.load || now.due.length || now.frame) {
        requestAnimationFrame(check);
        return;
      }
      requestAnimationFrame(() => requestAnimationFrame(() => {
        clearTimeout(late);
        resolve({ ...now, rendered: true });
      }));
    };
    check();
  }), 15000);
  expect(left, `the page has nothing left to read or draw after ${what}`)
    .toEqual({ load: null, due: [], frame: false, rendered: true });
}

/** `now` is where `was` was: the same card at the same height, the same focus, selection, open
 * parts and inner scroll, and no card made or replaced but those in `changed`. */
export function expectPlaceKept(was, now, what, changed = []) {
  const others = (ids) => ids.filter((id) => !changed.includes(Number(id)));
  expect.soft(now.first, `${what}: the first card in view`).toBe(was.first);
  expect.soft(Math.abs(Math.round(now.offset - was.offset)), `${what}: px the first card in view moved`).toBe(0);
  for (const part of ["focus", "selected", "open", "inner"]) expect.soft(now[part], `${what}: ${part}`).toEqual(was[part]);
  expect.soft(others(Object.keys(now.made)), `${what}: unchanged cards made`).toEqual([]);
  expect.soft(others(now.replaced), `${what}: unchanged cards replaced`).toEqual([]);
  expect.soft(now.said, `${what}: read out`).toEqual([]);
}
