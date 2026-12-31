// Cases for the plan-lessons dialog, run by tests/ui.rs against alice's own web UI: the run
// dialog and the confirmation dialog of ui/index.html on a small fake page
// (tests/fake-page.cjs), with the page's own code from ui/app.js (openTopic,
// showPlanLessons, api...), calling the real endpoints. tests/ui.rs gives alice plan-lessons
// with two lessons: "Keep checks small." (run r1, confirmed twice) and "Use one big step."
// (run r2, contradicted once).
//
//   node tests/plan_lessons.test.cjs http://127.0.0.1:PORT TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const contrastOf = require("./factory-contrast.cjs");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: plan_lessons.test.cjs BASE_URL TOKEN");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const found = (re) => {
  const match = re.exec(app);
  assert.ok(match, `app.js has ${re}`);
  return match[0];
};
const code = [statement("const andList ="), statement("let shownTopic")];
for (const button of ["#run-close", "#confirm-cancel"]) {
  code.push(found(new RegExp(`^ *\\$\\("${button}"\\)\\.addEventListener\\("click".*$`, "m")));
}

const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document,
  Node,
  HTMLElement: Element,
  signIn: Promise.resolve(),
  authLost: false,
  token,
  SESSION_ENDED: "The session ended",
  UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: (p, options) => fetch(base + p, options),
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: {},
  markdownShown: { topic: (text) => sandbox.el("div", { class: "md", text }) },
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
for (const id of ["run-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
vm.runInContext(`"use strict";\n${code.join("\n")}`, sandbox, { filename: "app.js" });
const page = vm.runInContext("({ openTopic })", sandbox);
for (const id of ["#run-dialog", "#confirm-dialog"]) sandbox.guardDialog($(id));

const runDialog = $("#run-dialog");
const report = $("#run-report");
const desc = (n) => !n ? "missing node" : n.id ? `#${n.id}` : `${n.localName}.${n.className} ${n.textContent.slice(0, 40)}`;
const visible = (n) => {
  for (let at = n; at?.localName; at = at.parentNode) {
    if (at.hidden || (at.localName === "dialog" && !at.open)) return false;
  }
  return true;
};

/// What the endpoint answers for `method path`, as JSON, with its status.
async function raw(method, p) {
  const res = await fetch(base + p, { method, headers: { Authorization: `Bearer ${token}` } });
  return { status: res.status, body: await res.json() };
}

const rowOf = (text) => report.querySelectorAll("li").find((li) => li.querySelector(".lesson-text")?.textContent === text);
const lines = (row) => row.querySelectorAll("p").map((p) => p.textContent);
const buttons = (row) => Object.fromEntries(row.querySelectorAll("button").map((b) => [b.textContent, b]));
const pressed = (row) => ["Useful", "Not useful", "Pin"].filter((t) => buttons(row)[t].getAttribute("aria-pressed") === "true");
const when = (date) => sandbox.stamp(Date.parse(`${date.replace(" ", "T")}Z`));

/// Presses `button`, a toggle: while the request runs it is busy (aria-disabled, #2670) and says so, then it
/// says what it did, keeping the focus.
async function press(button) {
  const text = button.textContent;
  button.focus();
  const done = fire(button, "click");
  assert.ok(((b) => b.getAttribute("aria-disabled") === "true" && !b.disabled)(button), `${text} is busy while it saves`);
  assert.equal(button.textContent, "Saving…");
  await done;
  assert.ok(((b) => !b.disabled && !b.hasAttribute("aria-disabled"))(button));
  assert.equal(button.textContent, text);
  assert.equal(document.activeElement, button, `focus stays on ${text}`);
}

async function run() {
  await page.openTopic("plan-lessons");
  assert.ok(runDialog.open, `plan-lessons opens: ${toasts}`);
  assert.equal($("#run-h").textContent, "Knowledge: plan-lessons");
  const list = report.querySelector(".lesson-list");
  assert.equal(list.getAttribute("role"), "list", "a list styled without markers says it is one");
  assert.equal(list.children.length, 2);

  // Each lesson: where it came from, its counts, what the drafter does with it, and the
  // owner's say as toggles named for the lesson.
  const small = rowOf("Keep checks small.");
  const big = rowOf("Use one big step.");
  assert.deepEqual(lines(small), ["Keep checks small.", `Run r1 · ${when("2026-11-28 00:00:00")}`,
    "Confirmed by 2 later runs, contradicted by 0 later runs. The drafter reads it."]);
  assert.deepEqual(lines(big).slice(1), [`Run r2 · ${when("2026-11-28 01:00:00")}`,
    "Confirmed by 0 later runs, contradicted by 1 later run. Contradicted more often than confirmed: the drafter doesn't read it until you mark it useful or pin it."]);
  const actions = small.querySelector(".lesson-actions");
  assert.equal(actions.getAttribute("role"), "group");
  assert.equal(actions.getAttribute("aria-label"), "Your say on: Keep checks small.");
  assert.deepEqual(Object.keys(buttons(small)), ["Useful", "Not useful", "Pin", "Delete lesson"]);
  for (const b of Object.values(buttons(small))) {
    assert.equal(b.getAttribute("type"), "button");
    assert.ok(b.getAttribute("aria-label").startsWith(`${b.textContent}: `), "the name starts with what it shows");
  }
  assert.deepEqual(pressed(small), []);

  // Useful: the drafter reads a contradicted lesson; pressed again, the counts decide again.
  const bigUseful = buttons(big).Useful;
  await press(bigUseful);
  assert.deepEqual(pressed(big), ["Useful"]);
  assert.equal(lines(big)[2], "Confirmed by 0 later runs, contradicted by 1 later run. The drafter reads it.");
  // Not useful: the drafter stops reading it. Pin takes that back and has it read first.
  const smallButtons = buttons(small);
  await press(smallButtons["Not useful"]);
  assert.deepEqual(pressed(small), ["Not useful"]);
  assert.ok(lines(small)[2].endsWith("You marked it not useful: the drafter doesn't read it."), lines(small)[2]);
  await press(smallButtons.Pin);
  assert.deepEqual(pressed(small), ["Pin"]);
  assert.ok(lines(small)[2].endsWith("Pinned: the drafter always reads it, before the others."), lines(small)[2]);
  await press(bigUseful);
  assert.deepEqual(pressed(big), []);
  assert.ok(lines(big)[2].includes("Contradicted more often than confirmed"), lines(big)[2]);
  const kept = (await raw("GET", "/api/kb/plan-lessons")).body.lessons;
  const saved = (text) => kept.find((l) => l.text === text);
  assert.equal(saved("Keep checks small.").pinned, true);
  assert.equal(saved("Keep checks small.").feedback, null);
  assert.equal(saved("Use one big step.").feedback, null);

  // Add lesson: a label above the field, a hint below it, and errors inline in plain words,
  // keeping what was typed.
  const input = $("#lesson-new");
  const form = input.closest("form");
  const add = form.querySelector('button[type="submit"]');
  const addError = $("#lesson-new-error");
  assert.equal(form.querySelector('label[for="lesson-new"]').textContent, "New lesson");
  assert.deepEqual(input.getAttribute("aria-describedby").split(" "), ["lesson-new-hint", "lesson-new-error"]);
  assert.ok($("#lesson-new-hint").className.split(" ").includes("muted"));
  assert.equal(addError.getAttribute("role"), "alert");
  assert.equal(add.textContent, "Add lesson");
  assert.ok(add.className.split(" ").includes("primary"), "Add lesson is the form's one primary button");
  input.value = "  ";
  await fire(form, "submit");
  assert.equal(addError.textContent, "Write the lesson first.");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, input);
  input.value = "keep checks small";
  const repeated = fire(form, "submit");
  assert.ok(((b) => b.getAttribute("aria-disabled") === "true" && !b.disabled)(add), "Add lesson is busy while it adds");
  assert.equal(add.textContent, "Adding…");
  await repeated;
  assert.equal(addError.textContent, "That lesson is already in plan-lessons.");
  assert.equal(input.value, "keep checks small", "what was typed stays");
  assert.ok(((b) => !b.disabled && !b.hasAttribute("aria-disabled"))(add));
  assert.equal(add.textContent, "Add lesson");
  input.value = "Give UI steps an hour.";
  await fire(form, "submit");
  assert.equal(addError.textContent, "");
  assert.ok(!input.hasAttribute("aria-invalid"));
  assert.equal(input.value, "");
  assert.equal(toasts.at(-1), "Added the lesson: the drafter reads it with the others");
  assert.equal(list.children.length, 3);
  const mine = list.children[0];
  assert.equal(mine, rowOf("Give UI steps an hour."), "a new lesson goes first");
  assert.ok(lines(mine)[1].startsWith("Added by you · "), lines(mine)[1]);
  assert.equal(lines(mine)[2], "No later run has confirmed or contradicted it yet. The drafter reads it.");
  assert.equal(document.activeElement, input);

  // A lesson gone meanwhile: the error shows in the server's words, and the next change
  // clears it and redraws the lessons without it.
  const id = saved("Use one big step.").id;
  assert.equal((await raw("DELETE", `/api/kb/plan-lessons/${id}`)).status, 200);
  const bigPin = buttons(big).Pin;
  await press(bigPin);
  const error = report.querySelector(".lesson-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(error.textContent, "That lesson is no longer in plan-lessons.");
  assert.deepEqual(pressed(big), []);
  await press(buttons(mine).Pin);
  assert.equal(error.textContent, "");
  assert.deepEqual(pressed(mine), ["Pin"]);
  assert.equal(rowOf("Use one big step."), undefined, "the lesson gone is no longer shown");
  assert.equal(list.children.length, 2);

  // WCAG AA contrast in both themes, pressed toggles and the error included.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.ok(/\.btn\[aria-pressed="true"\] \{[^}]*border-color: var\(--accent\)/.test(css),
    "a pressed toggle shows by more than its fill");
  error.textContent = "An error, for its contrast.";
  const nodes = [report, ...report.querySelectorAll("*")].filter(visible);
  contrastOf(css, desc)(nodes, nodes.filter((n) => n.matches("button, input") && !n.disabled));
  error.textContent = "";

  await fire($("#run-close"), "click");
  assert.ok(!runDialog.open);
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: plan-lessons shows counts and takes Useful, Not useful, Pin and new lessons");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
