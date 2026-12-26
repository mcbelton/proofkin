// The dialog contract (issue #2565, rules 8 and 9), checked on the test agent.
//
// Rule 8, the confirm dialog, with friction by recoverability (#2672, ux/tiers.mjs): a recoverable
// action doesn't confirm (it runs at once with its Undo: tests/recoverable.spec.mjs); an
// unrecoverable or merge-leading one confirms in #confirm-dialog, an alertdialog named by its
// title, whose first focus is safe (Cancel, or the name to type), and Escape cancels it; none
// reads "Are you sure?", "OK" or "Confirm"; and every action label names a verb and its object.
// Every confirmation in the scripts the page serves is read from their text (ux/confirms.mjs),
// so one the test agent never shows is checked too, and each is shown once through the page's
// own confirmDialog.
//
// Rule 9, closing a changed form: a form dialog nothing changed in closes at once on Escape and on
// its Cancel; changed, either asks "Discard …?" with Keep editing focused, Keep editing goes back
// to the field with the edit kept, and Discard closes it.
import { test, expect } from "../ux/fixtures.mjs";
import { describeFailures, uxFailures } from "../ux/run.mjs";
import { asksForName, confirmationsIn, confirmFailures, tierOf } from "../ux/confirms.mjs";
import { pageSources } from "../ux/page-scripts.mjs";
import reviewNeeds from "../../tests/review-needs-layout.test.cjs";

reviewNeeds(test, expect);

test.use({ viewport: { width: 1440, height: 900 } });

test.describe("Schedule this plan", () => {
  test.use({ timezoneId: "America/Los_Angeles" });

  test("the picker, preview, toast and card keep the New York agent's time", async ({ page, agent }) => {
    const time_zone = { name: "America/New_York", offset_seconds: -18000, offsets: {} };
    const parts = { time: "09:00", days: [] };
    const next = [23, 24, 25].map((day) => Date.UTC(2026, 11, day, 14) / 1000);
    const schedules = [];
    await page.route("**/api/schedule-preview", (route) => route.fulfill({ json: { ok: true, time_zone, parts, next } }));
    await page.route("**/api/schedule-check", (route) => route.fulfill({ json: { warnings: [] } }));
    await page.route("**/api/schedules", (route) => {
      if (route.request().method() === "POST") {
        const body = route.request().postDataJSON();
        expect(body.when).toBe("daily 09:00");
        schedules.push({ ...body, when_parts: parts, enabled: true, steps: 1, next_unix: next[0] });
      }
      return route.fulfill({ json: { time_zone, schedules, warnings: [] } });
    });
    await page.goto(agent.link);
    await expect(page.locator("#me-name")).toHaveText("boss");
    await page.locator('#composer [data-mode="plan"]').click();
    await page.locator("#composer-input").fill("note @worker Read README.md");
    await page.locator("#schedule-open").click();
    await expect(page.locator("#when-time")).toHaveValue("09:00");
    await expect(page.locator("#when-zone")).toContainText("America/New_York");
    const time = "9:00 AM America/New_York";
    await expect(page.locator("#when-preview")).toContainText("Next runs:");
    const preview = await page.locator("#when-preview").innerText();
    expect(preview.match(/\b9:00\sAM America\/New_York/g)).toHaveLength(4);
    await page.locator("#schedule-name").fill("morning");
    await page.locator("#schedule-submit").click();
    await expect(page.locator("#toasts")).toContainText(time);
    const card = page.locator('[data-schedule="morning"]');
    await expect(card).toContainText(`Every day at ${time}`);
    await expect(card).toContainText(/Next run .*\b9:00\sAM America\/New_York/);
  });
});

/** Fewer confirmations than this found means the reading broke, not that the page asks less. */
const LEAST_CONFIRMATIONS = 60;
/** Fewer form dialogs than this checked means the sweep broke. */
const LEAST_FORM_DIALOGS = 10;
/** How long a dialog has to open or close after a key or click. */
const SETTLE = 5000;
/** The time the form dialog sweep allows each dialog on top of the test's own timeout: a few
 * SETTLE waits, since a dialog that fails a step waits that out. */
const PER_FORM_DIALOG = 4 * SETTLE;

/** Attaches `failures` as the summary reporter reads them, under screen `screen`, then fails the
 * test if there are any. */
async function report(testInfo, screen, failures) {
  const found = failures.map((f) => ({ screen, width: 1440, theme: "light", ...f }));
  await testInfo.attach("ux-failures", { body: JSON.stringify(found, null, 2), contentType: "application/json" });
  expect(failures, `${screen}: ${failures.length} UX failure(s)\n${describeFailures(failures)}`).toEqual([]);
}

/** Calls the agent's API as the test, not as the page. */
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

/** The page's scripts as files of ui/ (ux/page-scripts.mjs: each script on its own, or a release
 * bundle read back through its source map), each { file, text }; and a failure for each served
 * script that isn't those files as they are, so what is read is what the page runs and no
 * confirmation goes unread. */
async function pageScripts(page) {
  const { scripts, failures } = await pageSources(page);
  return { scripts, failures: failures.map((f) => ({ check: "confirm-dialog", ...f })) };
}

/** A reading of a title or label with sample words in place of what it computes as it runs. */
const sample = (reading) => reading.replaceAll("{…}", "#1190").replaceAll("{?}", "back");

/** Every confirmation in `scripts`. */
const confirmationsOf = (scripts) => scripts.flatMap(({ file, text }) => confirmationsIn(text, file));

test("rule 8 reads its failures in a page's confirmations", () => {
  // The checks find what they are for: a vague title or button, a label with no object, a merge
  // or a loss that opens on its action, and a recoverable action that confirms at all; and pass
  // a confirmation that keeps the contract, one with a name to type, and rule 9's question.
  const src = [
    'confirmDialog({ title: "Are you sure?", confirm: "OK", irreversible: true });',
    'confirmDialog({ title: `Stop ${x}?`, confirm: "Turn off", danger: true, irreversible: true });',
    'const label = "Confirm"; confirmDialog({ title: "Remove it?", confirm: label, irreversible: true });',
    'confirmDialog({ title: `Merge #${n}?`, confirm: `Merge #${n} anyway` });',
    'confirmDialog({ title: `Release the hold on #${n}?`, confirm: `Release hold on #${n}`, irreversible: true });',
    'confirmDialog({ title: `Delete schedule ${s}?`, confirm: "Delete schedule", danger: true });',
    'confirmDialog({ title: `Delete ${repo}?`, confirm: "Delete repository", typed: repo });',
    'function ask({ title = "x", confirm = "y" }) {}',
  ].join("\n");
  const found = confirmationsIn(src, "inline.js");
  expect(found.map((c) => c.line)).toEqual([1, 2, 3, 4, 5, 6, 7]);
  expect(found.map((c) => tierOf(c).tier)).toEqual([
    "unrecoverable", "unrecoverable", "unrecoverable", "merge-leading", "unrecoverable", "unrecoverable", "unrecoverable",
  ]);
  expect(confirmFailures(found).map((f) => `${f.element} ${f.measurement}`)).toEqual([
    'inline.js:1 its title reads "Are you sure?"',
    'inline.js:1 its action button reads "OK"',
    "inline.js:1 its action label \"OK\" doesn't name a verb and its object",
    'inline.js:2 its action label "Turn off" doesn\'t name a verb and its object',
    'inline.js:3 its action button reads "Confirm"',
    "inline.js:3 its action label \"Confirm\" doesn't name a verb and its object",
    "inline.js:4 it leads to a merge, so it passes irreversible: true and opens on Cancel (irreversible: not given)",
    "inline.js:6 it can't be undone, so it passes irreversible: true and opens on Cancel (irreversible: not given)",
  ]);

  // In the audit's scripts: removing a handler is recoverable, so its confirmation fails however
  // it is worded; New from an idea's question before it closes is rule 9's, with no tier.
  const handler = confirmationsIn('confirmDialog({ title: `Remove the handler ${k}?`, confirm: "Remove handler", irreversible: true });', "ui/inbox.js");
  expect(handler.map((c) => tierOf(c).tier)).toEqual(["recoverable"]);
  expect(confirmFailures(handler).map((f) => `${f.element} ${f.measurement}`)).toEqual([
    "ui/inbox.js:1 it is recoverable (a removed handler can be brought back for 10 minutes; restore: POST /api/inbox/actions/{kind}/restore), so it runs at once with a timed inline Undo and doesn't confirm",
  ]);
  const question = confirmationsIn('confirmDialog({ title: "Close New from an idea?", confirm: "Close New from an idea" });', "ui/idea.js");
  expect(question.map((c) => tierOf(c).tier)).toEqual(["question"]);
  expect(confirmFailures(question)).toEqual([]);
});

test("rule 8: a recoverable action doesn't confirm; every other names its object, says no OK, opens on Cancel and closes on Escape", async ({ signedIn: page }, testInfo) => {
  const { scripts, failures } = await pageScripts(page);
  const all = confirmationsOf(scripts);
  if (all.length < LEAST_CONFIRMATIONS) {
    failures.push({ check: "confirm-dialog", element: "the page's scripts", measurement: `${all.length} confirmations found, fewer than ${LEAST_CONFIRMATIONS}: the reading missed some` });
  }
  failures.push(...confirmFailures(all));

  // Each that confirms, shown once through the page's own confirmDialog: an alertdialog named by
  // its title, its words as written, its first focus on Cancel when it passes irreversible: true,
  // in its field when it names a name to type; Escape cancels it, and so does its Cancel. A
  // recoverable one has failed already: it doesn't confirm at all.
  const shown = all.filter((c) => c.title?.length && c.confirm?.length && tierOf(c).tier !== "recoverable").map((c) => ({
    element: `${c.file}:${c.line}`,
    title: sample(c.title[0]),
    confirm: sample(c.confirm[0]),
    cancel: sample(c.cancel?.[0] ?? "Cancel"),
    irreversible: c.irreversible === "true" ? true : [null, "false"].includes(c.irreversible) ? false : null,
    typed: asksForName(c) ? "acme/app" : "",
  }));
  const open = (c) => page.evaluate((c) => {
    const found = [];
    const fail = (measurement) => found.push({ check: "confirm-dialog", element: c.element, measurement });
    const dialog = document.querySelector("#confirm-dialog");
    const named = () => (dialog.getAttribute("aria-labelledby") ?? "").split(/\s+/)
      .map((id) => document.getElementById(id)?.textContent ?? "").join(" ").trim();
    try {
      window.__confirmAnswer = window.confirmDialog({
        title: c.title, confirm: c.confirm, cancel: c.cancel, irreversible: c.irreversible === true, typed: c.typed,
      });
    } catch (err) {
      fail(`confirmDialog refuses it: ${err.message}`);
      return { found, open: false };
    }
    if (!dialog.open) fail("#confirm-dialog doesn't open");
    if (dialog.getAttribute("role") !== "alertdialog") fail(`#confirm-dialog's role is ${dialog.getAttribute("role")}, not alertdialog`);
    if (named() !== c.title) fail(`#confirm-dialog is named "${named()}", not its title "${c.title}"`);
    const ok = document.querySelector("#confirm-ok");
    const cancel = document.querySelector("#confirm-cancel");
    if (ok.textContent !== c.confirm) fail(`its action button reads "${ok.textContent}", not "${c.confirm}"`);
    if (cancel.textContent !== c.cancel) fail(`its cancel button reads "${cancel.textContent}", not "${c.cancel}"`);
    const first = document.activeElement;
    const on = first?.id || first?.localName;
    if (c.typed && first?.id !== "confirm-typed-input") fail(`it asks for a name to type but opens on ${on}, not its field`);
    else if (!c.typed && c.irreversible === true && first !== cancel) fail(`it can't be undone but opens on ${on}, not Cancel`);
    else if (!c.typed && c.irreversible === false && first !== ok) fail(`it opens on ${on}, not its action`);
    else if (!c.typed && c.irreversible === null && first !== ok && first !== cancel) fail(`it opens on ${on}, neither of its buttons`);
    return { found, open: dialog.open };
  }, c);
  // The dialog's close event comes as a task of its own: the answer, or "open" when it stays.
  const answered = () => page.evaluate(async () => {
    const yes = await Promise.race([window.__confirmAnswer, new Promise((done) => setTimeout(() => done("open"), 2000))]);
    if (yes === "open") {
      document.querySelector("#confirm-dialog").close();
      await window.__confirmAnswer;
    }
    return yes;
  });
  for (const c of shown) {
    const fail = (measurement) => failures.push({ check: "confirm-dialog", element: c.element, measurement });
    for (const how of ["Escape", "its Cancel"]) {
      const { found, open: opened } = await open(c);
      if (how === "Escape") failures.push(...found);
      if (!opened) break;
      if (how === "Escape") await page.keyboard.press("Escape");
      else await page.evaluate(() => document.querySelector("#confirm-cancel").click());
      const yes = await answered();
      if (yes === "open") fail(`${how} doesn't close it`);
      else if (yes) fail(`${how} answers yes`);
    }
  }

  // As a person meets one: the longest title, shown, passes the page's checks and axe's.
  const longest = shown.reduce((a, b) => (b.title.length + b.confirm.length > a.title.length + a.confirm.length ? b : a), shown[0]);
  if (longest) {
    await page.evaluate((c) => { window.__answer = window.confirmDialog({ ...c, irreversible: c.irreversible === true }); }, longest);
    await expect(page.getByRole("alertdialog", { name: longest.title, exact: true })).toBeVisible();
    const { failures: measured } = await uxFailures(page, { root: "#confirm-dialog" });
    failures.push(...measured.map((f) => ({ ...f, element: `${f.element} (${longest.element})` })));
    await page.keyboard.press("Escape");
    await expect(page.locator("#confirm-dialog")).toBeHidden();
    expect(await page.evaluate(() => window.__answer)).toBe(false);
  }
  await testInfo.attach("confirmations", { body: JSON.stringify(all.map((c) => ({ ...c, ...tierOf(c) })), null, 2), contentType: "application/json" });
  await report(testInfo, "Confirm dialog", failures);
});

test("rule 8: Release all merges opens on Cancel, and Escape keeps every merge held", async ({ page, agent }) => {
  await call(agent, "PUT", "/api/plans/merge-freeze", { frozen: true });
  try {
    await page.goto(agent.link);
    await expect(page.locator("#me-name")).toHaveText("boss");
    await page.evaluate(() => { location.hash = "#settings/github"; });
    const freeze = page.locator("#plan-merge-freeze");
    await expect(freeze).toHaveAttribute("aria-checked", "true");
    await expect(freeze).toBeEnabled();
    await freeze.click();
    const dialog = page.getByRole("alertdialog", { name: "Release all merges?", exact: true });
    await expect(dialog).toBeVisible();
    await expect(page.locator("#confirm-cancel")).toBeFocused();
    await expect(page.locator("#confirm-ok")).toHaveText("Release all merges");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(freeze).toBeFocused();
    await expect(freeze).toHaveAttribute("aria-checked", "true");
    expect((await call(agent, "GET", "/api/plans/merge-freeze")).freeze).toBeTruthy();
    // Enter on the focused Cancel keeps them held too.
    await freeze.click();
    await expect(page.locator("#confirm-cancel")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(dialog).toBeHidden();
    expect((await call(agent, "GET", "/api/plans/merge-freeze")).freeze).toBeTruthy();
  } finally {
    await call(agent, "PUT", "/api/plans/merge-freeze", { frozen: false }).catch(() => {});
  }
});

/** What to type in field `type` (an input's type, or textarea) so it changes. */
const CHANGE = { email: "ux-check@example.com", url: "https://example.com/ux-check", number: "7", tel: "5550100" };
const EDITABLE = ["textarea", "input:not([type])", ...["text", "email", "url", "number", "tel"].map((t) => `input[type="${t}"]`)].join(", ");

/** The button that dismisses dialog `id`, as guardDialog knows it: #<name>-cancel, #<name>-close,
 * or Cancel among its .dialog-actions; the first shown and enabled. */
async function dismissButton(dialog, id) {
  const name = id.replace(/-dialog$/, "");
  const buttons = dialog.locator(`#${name}-cancel, #${name}-close, .dialog-actions button`);
  for (let i = 0; i < (await buttons.count()); i++) {
    const b = buttons.nth(i);
    const own = [`${name}-cancel`, `${name}-close`].includes(await b.getAttribute("id"));
    if (!own && (await b.textContent()).trim() !== "Cancel") continue;
    if ((await b.isVisible()) && (await b.isEnabled())) return b;
  }
  return null;
}

/** The first field of dialog shown and editable, and what to type in it. */
async function editableField(dialog) {
  const fields = dialog.locator(EDITABLE);
  for (let i = 0; i < (await fields.count()); i++) {
    const f = fields.nth(i);
    if (!(await f.isVisible()) || !(await f.isEditable())) continue;
    const type = (await f.getAttribute("type")) ?? "text";
    const typed = CHANGE[type] ?? "Changed by the UX check";
    if ((await f.inputValue()) === typed) continue;
    return { field: f, typed };
  }
  return null;
}

/** Whether `locator` reaches `state` within SETTLE. */
async function reaches(locator, state) {
  try {
    await locator.waitFor({ state, timeout: SETTLE });
    return true;
  } catch {
    return false;
  }
}

/** Whether `locator` has the focus within SETTLE. A dialog's close event, where the page moves
 * the focus on, comes a task after it hides, while the browser's own focus is on its opener. */
async function gets(locator) {
  try {
    await locator.evaluate((node, timeout) => new Promise((resolve, reject) => {
      const until = Date.now() + timeout;
      const check = () => {
        if (node === document.activeElement) resolve();
        else if (Date.now() > until) reject(new Error("not focused"));
        else setTimeout(check, 20);
      };
      check();
    }), SETTLE);
    return true;
  } catch {
    return false;
  }
}

/** Rule 9 on dialog `id`, which `open` opens: unchanged, Escape and its Cancel close it at once;
 * changed, each asks "Discard …?" with Keep editing focused, Keep editing keeps the edit and
 * goes back to it, and Discard closes it. The failures, or a reason it was skipped. */
async function dirtyDismissal(page, id, open) {
  const failures = [];
  const fail = (measurement) => failures.push({ check: "dirty-dismissal", element: `#${id}`, measurement });
  const dialog = page.locator(`#${id}`);
  const confirm = page.locator("#confirm-dialog");
  await open();
  if (!(await reaches(dialog, "visible"))) return { skipped: "it doesn't open" };
  const dismiss = await dismissButton(dialog, id);
  if (!dismiss) return { skipped: "it shows no Cancel or Close" };
  if (!(await editableField(dialog))) return { skipped: "it shows no field to type in" };

  // Unchanged: Escape, then its Cancel, close it at once.
  await dismiss.focus();
  await page.keyboard.press("Escape");
  if (await confirm.isVisible()) fail("unchanged, Escape asks before closing it");
  if (!(await reaches(dialog, "hidden"))) fail("unchanged, Escape doesn't close it");
  await page.evaluate(() => document.querySelectorAll("dialog[open]").forEach((d) => d.close()));
  await open();
  await reaches(dialog, "visible");
  await (await dismissButton(dialog, id))?.click();
  if (await confirm.isVisible()) fail("unchanged, its Cancel asks before closing it");
  if (!(await reaches(dialog, "hidden"))) fail("unchanged, its Cancel doesn't close it");
  await page.evaluate(() => document.querySelectorAll("dialog[open]").forEach((d) => d.close()));
  if (failures.length) return { failures };

  // Changed: Escape asks; Keep editing has the focus, and goes back to the field, edit kept.
  await open();
  await reaches(dialog, "visible");
  const edit = await editableField(dialog);
  if (!edit) {
    fail("opened again, it shows no field to type in");
    return { failures };
  }
  const { field, typed } = edit;
  await field.fill(typed);
  // What the field kept of it (a maxlength or the page's own handler may shorten or change it).
  const kept = await field.inputValue();
  if (await dialog.evaluate((d) => typeof d.askToClose === "function")) return keptOnClose(page, id, open, edit, kept, fail, failures);
  await (await dismissButton(dialog, id)).focus();
  await page.keyboard.press("Escape");
  const asked = async (how) => {
    if (!(await reaches(confirm, "visible"))) {
      fail(`changed, ${how} closes it without asking`);
      return false;
    }
    const title = (await page.locator("#confirm-h").textContent()).trim();
    if (!/^Discard \S.*\?$/.test(title)) fail(`changed, ${how} asks "${title}", not "Discard …?"`);
    const keep = page.locator("#confirm-cancel");
    if ((await keep.textContent()).trim() !== "Keep editing") fail(`changed, ${how}'s question offers "${await keep.textContent()}", not Keep editing`);
    if (!(await keep.evaluate((b) => b === document.activeElement))) fail(`changed, ${how}'s question doesn't open on Keep editing`);
    if ((await page.locator("#confirm-ok").textContent()).trim() !== "Discard") fail(`changed, ${how}'s question's action isn't Discard`);
    return true;
  };
  if (await asked("Escape")) {
    await page.locator("#confirm-cancel").click();
    await reaches(confirm, "hidden");
    if (!(await dialog.isVisible())) fail("Keep editing closes it");
    else {
      if ((await field.inputValue()) !== kept) fail("Keep editing loses what was typed");
      if (!(await gets(field))) fail("Keep editing doesn't go back to the changed field");
    }
  }
  // Its Cancel asks too, and Discard closes it.
  if (await dialog.isVisible()) {
    await (await dismissButton(dialog, id))?.click();
    if (await asked("its Cancel")) {
      await page.locator("#confirm-ok").click();
      await reaches(confirm, "hidden");
      if (!(await reaches(dialog, "hidden"))) fail("Discard doesn't close it");
    }
  }
  await page.evaluate(() => document.querySelectorAll("dialog[open]").forEach((d) => d.close()));
  return { failures };
}

/** Rule 9 on a changed dialog `id` whose script sets `askToClose` (New from an idea's), which
 * keeps what was typed when it closes (principle 4): Escape asks its own question, whose Cancel
 * keeps the dialog and the edit; its Cancel closes it as it says; and opened again, the edit
 * `kept` is still in its field. Nothing is lost, so nothing asks "Discard …?". */
async function keptOnClose(page, id, open, { field }, kept, fail, failures) {
  const dialog = page.locator(`#${id}`);
  const confirm = page.locator("#confirm-dialog");
  await (await dismissButton(dialog, id)).focus();
  await page.keyboard.press("Escape");
  if (!(await reaches(confirm, "visible"))) fail("changed, Escape closes it without asking");
  else {
    await page.locator("#confirm-cancel").click();
    await reaches(confirm, "hidden");
    if (!(await dialog.isVisible())) fail("changed, Escape's question's Cancel closes it");
    else if ((await field.inputValue()) !== kept) fail("changed, Escape's question's Cancel loses what was typed");
  }
  if (await dialog.isVisible()) {
    await (await dismissButton(dialog, id))?.click();
    if (!(await reaches(dialog, "hidden"))) fail("changed, its Cancel doesn't close it");
  }
  await page.evaluate(() => document.querySelectorAll("dialog[open]").forEach((d) => d.close()));
  await open();
  if (!(await reaches(dialog, "visible"))) fail("opened again, it doesn't open");
  else if ((await field.inputValue()) !== kept) fail("closed changed and opened again, it lost what was typed");
  await page.evaluate(() => document.querySelectorAll("dialog[open]").forEach((d) => d.close()));
  return { failures };
}

test("first use moves focus into each dialog and Escape returns it to the opener", async ({ signedIn: page }) => {
  const ids = await page.locator("dialog").evaluateAll((dialogs) => dialogs.map((d) => d.id));
  expect(ids.length).toBeGreaterThanOrEqual(66);
  for (const id of ids) {
    const dialog = page.locator(`#${id}`);
    expect(await dialog.evaluate((d) => {
      if (d.firstElementChild?.localName !== "template") return "already built";
      const opener = document.getElementById("settings-open");
      opener.focus();
      window.prepareDialog(`#${d.id}`).showModal();
      // Check native restoration before a screen's close handler chooses a replacement
      // for its real opener (which this sweep doesn't use).
      d.addEventListener("close", () => {
        d.focusRestored = document.activeElement === opener;
      }, { capture: true, once: true });
      return d.contains(document.activeElement) ? "focused" : "focus outside";
    }), id).toBe("focused");
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveJSProperty("focusRestored", true, { timeout: SETTLE });
    await expect(dialog).toBeHidden();
  }
  await expect(page.locator("#settings-template")).toHaveCount(1);
});

test("rule 9: a form dialog closes at once unchanged, and asks before losing a change", async ({ signedIn: page }, testInfo) => {
  // Every dialog whose content is a form, as guardDialog tells them, opened as it is.
  const ids = await page.evaluate(() => [...document.querySelectorAll("dialog")]
    .filter((d) => d.id && d.id !== "confirm-dialog" &&
      [...(d.firstElementChild?.content ?? d).children].some((c) => c.localName === "form"))
    .map((d) => d.id));
  // The sweep's length grows with the page's form dialogs; one timeout for all of them runs out.
  testInfo.setTimeout(testInfo.timeout + ids.length * PER_FORM_DIALOG);
  const failures = [];
  const checked = [];
  const skipped = {};
  for (const id of ids) {
    const open = () => page.evaluate((i) => {
      document.querySelectorAll("dialog[open]").forEach((d) => d.close());
      window.prepareDialog(`#${i}`).showModal();
    }, id);
    const result = await dirtyDismissal(page, id, open);
    if (result.skipped) skipped[id] = result.skipped;
    else {
      checked.push(id);
      failures.push(...result.failures);
    }
  }
  if (checked.length < LEAST_FORM_DIALOGS) {
    failures.push({ check: "dirty-dismissal", element: "the page's form dialogs", measurement: `${checked.length} of ${ids.length} checked, fewer than ${LEAST_FORM_DIALOGS}: the sweep missed them` });
  }
  await testInfo.attach("form-dialogs", { body: JSON.stringify({ checked, skipped }, null, 2), contentType: "application/json" });
  await report(testInfo, "Form dialogs", failures);
});

test("rule 9: a handler's dialog, opened as a person does, asks before losing a change", async ({ signedIn: page }, testInfo) => {
  await page.evaluate(() => { location.hash = "#settings/inbox"; });
  await expect(page.locator("#inbox-handlers .inbox-handler")).toHaveCount(2);
  const change = page.locator('#inbox-handlers [data-handler="review"] [data-handler-change]');
  const result = await dirtyDismissal(page, "inbox-handler-dialog", () => change.click());
  const failures = result.failures ?? [{ check: "dirty-dismissal", element: "#inbox-handler-dialog", measurement: `not checked: ${result.skipped}` }];
  await report(testInfo, "Inbox handler dialog", failures);
});
