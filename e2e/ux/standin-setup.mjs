// Set up answering here (#1847, ui/standin-setup.js) as the UX check walks it on the test agent:
// with the keyboard alone, each step held to the check's measurements and axe. The test agent has
// no Work IQ and no model, so what would need them comes from routes of the check's own, in the
// shape the agent's API gives: the chats a search in Where it listens finds (GET
// /api/standin/chats), the subject and the questions suggested from the place's recent ones
// (POST /api/standin/setup/{subject,try-it}/suggest) and Try it's judged batch (POST
// /api/standin/setup/try-it). Nothing reaches Microsoft 365. Every other request goes to the
// agent: adding the place, each step's save and skip, Skills' suggestions (its skills and MCP
// servers, on this machine) and the file Sources adds.
import { expect } from "@playwright/test";
import { uxFailures } from "./run.mjs";
import { classify, describeNotFailing, ruleOf } from "./rules.mjs";

/** The flow's dialog. */
export const SETUP = "#standin-setup-dialog";

/** The subject Subject suggests, and what the place's questions ask about most. */
export const SUBJECT = "Release dates and what each release ships";
const ASKED = [{ subject: "release dates", questions: 4 }, { subject: "what ships", questions: 2 }];

/** The questions Try it suggests from the place's recent ones. */
export const QUESTIONS = [
  "When does the next release ship?",
  "Is the export fix in this release?",
  "Who signs off on a release?",
  "Can a release slip a week?",
  "Where are the release notes?",
];

/** Who asks Try it's questions. */
export const ASKER = "Adele Vance <adele@contoso.com>";

/** The file Sources adds to the flow's topic: Markdown, read on the agent. */
export const SOURCE_FILE = {
  name: "release.md",
  mimeType: "text/markdown",
  buffer: Buffer.from("# Releases\n\nA release ships on the first Monday of each month, with its notes in the wiki.\n"),
};

/** What reading the place's recent questions did, as the suggestions say it. */
const READ = {
  questions: 6, messages: 42, dropped: 0, calls: 2, days: 30, notes: [],
  shown: "read 42 messages from the last 30 days, 6 of them questions, in 2 Work IQ calls",
};

/** A place of its own for each test, on the agent its worker shares: a group chat named
 * `${word} crew ${width}`, the topic its flow makes, and the place as the flow names it
 * (`shown`, the agent's words: the group chat "…"). */
export function placeFor(testInfo, word, width) {
  const n = `${width}${testInfo.repeatEachIndex ? `r${testInfo.repeatEachIndex}` : ""}`;
  const key = word.toLowerCase();
  const name = `${word} crew ${n}`;
  return { id: `19:${key}${n}@thread.v2`, name, kind: "group", topic: `${key}${n}faq`, shown: `the group chat "${name}"` };
}

/** Each question of Try it's batch as POST /api/standin/try judges one: the first answered from
 * the flow's topic, the others a message taken. */
function trial(question, i, topic, asker) {
  const answered = i === 0;
  const reason = answered
    ? `The topic ${topic} covers it, so the stand-in answers.`
    : `Nothing in ${topic} says, so the stand-in takes a message for you.`;
  return {
    decision: answered ? "answer" : "take-message", rule: answered ? 8 : 7, reason, reasons: [reason],
    asker, question, topic: answered ? topic : null, sources: [],
    reply: answered
      ? "boss's stand-in (AI): A release ships on the first Monday of each month."
      : "boss's stand-in (AI): boss is out. I've saved your question for them.",
    note: "judged as if the stand-in were on and you away: nothing is kept, and it counts toward no limit",
  };
}

/** The routes of the check's own for `place` (see the file's head). Try it's batch answers the
 * flow as the agent has it (its open request gives it, changing nothing on a flow under way)
 * with the trials, as the agent answers a batch it judged. */
export async function routeTheFlow(page, place) {
  await page.route((url) => url.pathname === "/api/standin/chats", (route) => route.fulfill({
    json: { search: new URL(route.request().url()).searchParams.get("search") ?? "", chats: [{ id: place.id, name: place.name, kind: place.kind }], more: false },
  }));
  await page.route((url) => /^\/api\/standin\/setup\/(subject|try-it)\/suggest$/.test(url.pathname), (route) => {
    const { place: asked } = route.request().postDataJSON();
    const suggested = route.request().url().includes("/subject/")
      ? { subject: SUBJECT, asked: ASKED, read: READ }
      : { questions: QUESTIONS, read: READ };
    return route.fulfill({ json: { place: asked, suggested } });
  });
  await page.route((url) => url.pathname === "/api/standin/setup/try-it", async (route) => {
    const body = route.request().postDataJSON();
    const opened = await route.fetch({
      url: new URL("/api/standin/setup", route.request().url()).href,
      postData: JSON.stringify({ place: body.place }),
    });
    const flow = await opened.json();
    const tried = body.questions.map((question, i) => trial(question, i, place.topic, { name: "Adele Vance", email: "adele@contoso.com" }));
    const judged = {};
    for (const t of tried) judged[t.decision] = (judged[t.decision] ?? 0) + 1;
    return route.fulfill({ json: { ...flow, tried, judged } });
  });
}

/** Presses Tab (Shift+Tab when `back`) until `target` has the focus, as a keyboard user reaches
 * it, failing when `max` presses don't; the focus it lands with shows (:focus-visible). */
export async function tabTo(page, target, { back = false, max = 120 } = {}) {
  await target.waitFor();
  const focused = () => target.evaluate((el) => el === document.activeElement);
  for (let i = 0; !(await focused()); i += 1) {
    if (i === max) throw new Error(`${target} isn't reached with ${back ? "Shift+Tab" : "Tab"} in ${max} presses`);
    await page.keyboard.press(back ? "Shift+Tab" : "Tab");
  }
  expect(await target.evaluate((el) => el.matches(":focus-visible")), `${target} shows its focus`).toBe(true);
}

/** Calls the agent's API as the test, not as the page. */
export async function call(agent, method, route, body) {
  const res = await fetch(`${agent.origin}${route}`, {
    method,
    headers: { Authorization: `Bearer ${agent.token}`, ...(body ? { "Content-Type": "application/json" } : {}) },
    body: body ? JSON.stringify(body) : undefined,
  });
  const json = await res.json().catch(() => null);
  if (!res.ok) throw new Error(`${method} ${route}: ${res.status} ${json?.error ?? ""}`);
  return json;
}

/** The place `place` as Where it listens has it saved, with its flow's progress. */
export async function savedPlace(agent, place) {
  const listening = await call(agent, "GET", "/api/standin/listening");
  return listening.chats.find((chat) => chat.id === place.id) ?? null;
}

/** Opens the Stand-in dialog from Settings › Stand-in and adds `place` in Where it listens, with
 * the keyboard: the dialog's tabs with the arrow keys, Add a chat, team or channel opened, a
 * search, and Add, which gives the place's mode the focus. */
export async function addPlace(page, place) {
  await page.evaluate(() => { location.hash = "#settings/standin"; });
  await expect(page.locator("#settings-standin-h")).toBeVisible();
  await tabTo(page, page.locator("#standin-open"), { max: 200 });
  await page.keyboard.press("Enter");
  await expect(page.locator("#standin-dialog")).toBeVisible();
  await expect(page.getByRole("tab", { name: "General", exact: true })).toBeFocused();
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  const tab = page.getByRole("tab", { name: "Where it listens", exact: true });
  await expect(tab).toBeFocused();
  await expect(tab).toHaveAttribute("aria-selected", "true");
  await tabTo(page, page.locator("#standin-find-section > summary"), { max: 400 });
  await page.keyboard.press("Enter");
  await expect(page.locator("#standin-find-section")).toHaveAttribute("open", "");
  await tabTo(page, page.locator("#standin-find-text"));
  await page.keyboard.type(place.name);
  await page.keyboard.press("Enter");
  await expect(page.locator("#standin-find-status")).toHaveText("1 chat found.");
  await tabTo(page, page.getByRole("button", { name: `Add ${place.name}`, exact: true }));
  await page.keyboard.press("Enter");
  await expect(page.getByRole("combobox", { name: `Mode in ${place.name}`, exact: true })).toBeFocused();
  await expect(page.locator("#standin-listened-status")).toContainText(`${place.name} added`);
}

/** Set up answering here, in the place's row, with the keyboard: it saves the place, then the
 * flow opens on its first step. */
export async function setUpHere(page, place) {
  await tabTo(page, page.getByRole("button", { name: `Set up answering here: ${place.name}`, exact: true }));
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog", { name: `Set up answering in ${place.shown}`, exact: true })).toBeVisible();
}

/** The flow shows step `n`, `name`: its heading has the focus, and the list of steps marks it as
 * the one it is on. */
export async function expectStep(page, n, name) {
  const heading = page.locator("#standin-setup-step-h");
  await expect(heading).toHaveText(`Step ${n} of 6: ${name}`);
  await expect(heading).toBeFocused();
  const current = page.getByRole("list", { name: "Steps", exact: true }).locator('li[aria-current="step"]');
  await expect(current).toHaveCount(1);
  await expect(current).toContainText(name);
}

/** Holds what shows under `root` to the UX check (run.mjs) as `screen`: keeps a screenshot and
 * axe's issues, and adds what fails to `found`, as screens.spec.mjs names them, and the known and
 * report-only findings (rules.mjs) to `found.known` and `found.reported`, printed as they show. */
export async function holdToTheCheck(page, testInfo, found, screen, { root = SETUP, measure = null } = {}) {
  const theme = testInfo.project.use.colorScheme;
  const width = page.viewportSize().width;
  const { failures, violations } = await uxFailures(page, { root, measure });
  await testInfo.attach(`${screen} at ${width} px, ${theme}`, { body: await page.screenshot(), contentType: "image/png" });
  await testInfo.attach("accessibility", { body: JSON.stringify(violations, null, 2), contentType: "application/json" });
  const sorted = classify(failures.map((f) => ({ screen, width, theme, ...f, rule: ruleOf(f, width) })), { screen, width, theme });
  found.push(...sorted.failing);
  (found.known ??= []).push(...sorted.known);
  (found.reported ??= []).push(...sorted.reported);
  const notFailing = describeNotFailing(sorted, `${screen} at ${width} px, ${theme}`);
  if (notFailing) console.log(notFailing);
}
