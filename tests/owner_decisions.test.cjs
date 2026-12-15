// Cases for the owner's decisions on the Knowledge page (owner-decisions, #1763), run by
// tests/ui.rs against the boss's own web UI: the run dialog and the confirmation dialog of
// ui/index.html on a small fake page (tests/fake-page.cjs), with the page's own code from
// ui/app.js (openTopic, showOwnerDecisions, api...), calling the real endpoints. tests/ui.rs
// gives the boss three decisions: "Release on Tuesdays only." and "Run heavy steps on
// #devboxes.", said in a Develop session at 09:00 and 09:01 UTC on 2026-12-01, and "Ship
// <b>only</b> after review & sign-off.", said on the Knowledge page at 09:02.
//
//   node tests/owner_decisions.test.cjs http://127.0.0.1:PORT TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const contrastOf = require("./factory-contrast.cjs");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, Text, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: owner_decisions.test.cjs BASE_URL TOKEN");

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
const confirm = $("#confirm-dialog");
const desc = (n) => !n ? "missing node" : n.id ? `#${n.id}` : `${n.localName}.${n.className} ${n.textContent.slice(0, 40)}`;
const visible = (n) => {
  for (let at = n; at?.localName; at = at.parentNode) {
    if (at.hidden || (at.localName === "dialog" && !at.open)) return false;
  }
  return true;
};
const tick = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
};

/// What the endpoint answers for `method path`, as JSON, with its status.
async function raw(method, p) {
  const res = await fetch(base + p, { method, headers: { Authorization: `Bearer ${token}` } });
  return { status: res.status, body: await res.json() };
}

const TUESDAYS = "Release on Tuesdays only.";
const DEVBOXES = "Run heavy steps on #devboxes.";
const MARKUP = "Ship <b>only</b> after review & sign-off.";
const rows = () => report.querySelector(".decision-list").children;
const rowOf = (text) => rows().find((li) => li.querySelector(".lesson-text")?.textContent === text);
const lines = (row) => row.querySelectorAll("p").filter((p) => visible(p) && p.textContent).map((p) => p.textContent);
const buttons = (row) => Object.fromEntries(row.querySelectorAll("button").filter(visible).map((b) => [b.textContent, b]));
const when = (date) => sandbox.stamp(Date.parse(`${date.replace(" ", "T")}Z`));
const listed = async () => (await raw("GET", "/api/kb/owner-decisions")).body.decisions;

/// Presses Delete decision on `row` and answers the confirmation (`yes` deletes), checking
/// what it says: its title names the decision. While the request runs, the button is
/// disabled and says so.
async function deleting(row, yes) {
  const remove = buttons(row)["Delete decision"];
  const words = row.querySelector(".lesson-text").textContent;
  remove.focus();
  const done = fire(remove, "click");
  await tick();
  assert.ok(confirm.open, "it asks first");
  assert.equal($("#confirm-h").textContent, `Delete the decision “${words}”?`);
  assert.equal($("#confirm-body").textContent, "The leads and the plan drafter no longer read it. Your other decisions stay as they are.");
  assert.equal($("#confirm-ok").textContent, "Delete decision");
  assert.equal(document.activeElement, $("#confirm-cancel"), "a destructive confirmation starts on Cancel");
  if (!yes) {
    await fire($("#confirm-cancel"), "click");
    await done;
    assert.equal(document.activeElement, remove, "focus goes back to Delete decision");
    return;
  }
  confirm.returnValue = "ok";
  confirm.close();
  await tick();
  assert.ok(((b) => b.getAttribute("aria-disabled") === "true" && !b.disabled)(remove), "Delete decision is busy while it deletes, keeping its focus (#2670)");
  assert.equal(remove.textContent, "Deleting…");
  await done;
}

async function run() {
  // Each decision: its words, then when and where it was said, and the owner's Edit and
  // Delete named for it. The decisions go a line at a time: there is no Delete topic.
  await page.openTopic("owner-decisions");
  assert.ok(runDialog.open, `owner-decisions opens: ${toasts}`);
  assert.equal($("#run-h").textContent, "Knowledge: owner-decisions");
  assert.ok($("#run-delete-topic").hidden, "no Delete topic: the agent refuses deleting the decisions whole");
  // Its Sharing says the agent keeps it private and marked personal, not that the owner did.
  assert.equal($("#run-sharing-now").textContent, "Private to you: no plan step gets it. Your decisions start private and marked personal: they stay private until you give them another scope.");
  assert.ok($("#run-sharing-personal").checked, "it is marked personal");
  const list = report.querySelector(".decision-list");
  assert.equal(list.getAttribute("role"), "list", "a list styled without markers says it is one");
  assert.equal(list.getAttribute("aria-label"), "Your decisions");
  assert.deepEqual(rows().map((li) => li.querySelector(".lesson-text").textContent), [TUESDAYS, DEVBOXES, MARKUP]);
  assert.deepEqual(lines(rowOf(TUESDAYS)), [TUESDAYS, `Said ${when("2026-12-01 09:00:00")}, in a Develop session`]);
  assert.deepEqual(lines(rowOf(DEVBOXES)).slice(1), [`Said ${when("2026-12-01 09:01:00")}, in a Develop session`]);
  assert.deepEqual(lines(rowOf(MARKUP)).slice(1), [`Said ${when("2026-12-01 09:02:00")}, on the Knowledge page`]);
  assert.equal(report.querySelector(".decision-error").textContent, "");
  const actions = rowOf(TUESDAYS).querySelector(".lesson-actions");
  assert.equal(actions.getAttribute("role"), "group");
  assert.equal(actions.getAttribute("aria-label"), `Your say on: ${TUESDAYS}`);
  assert.deepEqual(Object.keys(buttons(rowOf(TUESDAYS))), ["Edit decision", "Delete decision"]);
  for (const b of Object.values(buttons(rowOf(TUESDAYS)))) {
    assert.equal(b.getAttribute("type"), "button");
    assert.equal(b.getAttribute("aria-label"), `${b.textContent}: ${TUESDAYS}`);
  }
  // A decision's words are text, never markup.
  const markup = rowOf(MARKUP).querySelector(".lesson-text");
  assert.ok(markup.childNodes.length === 1 && markup.childNodes[0] instanceof Text);
  assert.equal(report.querySelector("b"), null);

  // Edit decision puts its words in a field in their place: the label above, the hint below;
  // Cancel puts them back.
  let row = rowOf(TUESDAYS);
  const edit = buttons(row)["Edit decision"];
  edit.focus();
  await fire(edit, "click");
  const form = row.querySelector("form");
  const input = form.querySelector('input[type="text"]');
  const formError = form.querySelector(".form-error");
  assert.ok(!form.hidden);
  assert.equal(edit.getAttribute("aria-expanded"), "true");
  assert.equal(edit.getAttribute("aria-controls"), form.id);
  assert.deepEqual(lines(row), [`Said ${when("2026-12-01 09:00:00")}, in a Develop session`,
    "One line in your own words, up to 300 characters. Saving dates it now, said on the Knowledge page."]);
  assert.equal(input.value, TUESDAYS);
  assert.equal(document.activeElement, input);
  assert.equal(form.querySelector(`label[for="${input.id}"]`).textContent, "Decision");
  const [hint, errorId] = input.getAttribute("aria-describedby").split(" ");
  assert.ok($(`#${hint}`).className.split(" ").includes("muted"));
  assert.equal(errorId, formError.id);
  assert.equal(formError.getAttribute("role"), "alert");
  assert.deepEqual(Object.keys(buttons(form)), ["Cancel", "Save decision"]);
  const save = buttons(form)["Save decision"];
  assert.ok(save.className.split(" ").includes("primary"), "Save decision is the form's one primary button");
  await fire(buttons(form).Cancel, "click");
  assert.ok(form.hidden);
  assert.deepEqual(Object.keys(buttons(row)), ["Edit decision", "Delete decision"]);
  assert.equal(edit.getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, edit);

  // Errors show inline in plain words, keeping what was typed: an empty decision in the page,
  // one the agent refuses in its words.
  await fire(edit, "click");
  input.value = "  ";
  await fire(form, "submit");
  assert.equal(formError.textContent, "Write the decision in a few words first.");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(document.activeElement, input);
  const long = "x".repeat(301);
  input.value = long;
  const refused = fire(form, "submit");
  assert.ok(((b) => b.getAttribute("aria-disabled") === "true" && !b.disabled)(save), "Save decision is busy while it saves");
  assert.equal(save.textContent, "Saving…");
  await refused;
  assert.equal(formError.textContent, "A decision is one line of at most 300 characters.");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(input.value, long, "what was typed stays");
  assert.ok(((b) => !b.disabled && !b.hasAttribute("aria-disabled"))(save));
  assert.equal(save.textContent, "Save decision");
  assert.equal((await listed())[0].text, TUESDAYS, "nothing was saved");

  // Saved: the decision changes in its place, said now on the Knowledge page, and focus goes
  // to its Edit decision.
  input.value = "Release on Wednesdays only.";
  await fire(form, "submit");
  assert.equal(toasts.at(-1), "Saved the decision: the leads and the plan drafter read it as you wrote it");
  const saved = await listed();
  assert.deepEqual(saved.map((d) => [d.text, d.said]), [
    ["Release on Wednesdays only.", "on the Knowledge page"], [DEVBOXES, "in a Develop session"], [MARKUP, "on the Knowledge page"],
  ]);
  assert.equal(rowOf(TUESDAYS), undefined);
  row = rows()[0];
  assert.deepEqual(lines(row), ["Release on Wednesdays only.", `Said ${when(saved[0].date)}, on the Knowledge page`]);
  assert.equal(document.activeElement, buttons(row)["Edit decision"]);
  assert.equal(rows().length, 3);

  // Delete decision asks first: Cancel deletes nothing.
  await deleting(rowOf(DEVBOXES), false);
  assert.equal((await listed()).length, 3, "Cancel deleted it");
  await deleting(rowOf(DEVBOXES), true);
  assert.equal(toasts.at(-1), "Deleted the decision");
  assert.deepEqual((await listed()).map((d) => d.text), ["Release on Wednesdays only.", MARKUP]);
  assert.equal(rowOf(DEVBOXES), undefined);
  assert.equal(document.activeElement, $("#run-close"), "its row gone, focus goes to Close");

  // A decision gone meanwhile: Save and Delete say so inline, in the agent's words, keeping
  // what was typed.
  const gone = (await listed()).find((d) => d.text === MARKUP);
  assert.equal((await raw("DELETE", `/api/kb/owner-decisions/${gone.id}`)).status, 200);
  const stale = rowOf(MARKUP);
  await fire(buttons(stale)["Edit decision"], "click");
  const staleInput = stale.querySelector('input[type="text"]');
  staleInput.value = "Ship after review.";
  await fire(stale.querySelector("form"), "submit");
  const staleError = stale.querySelector("form .form-error");
  assert.equal(staleError.textContent, "That decision is no longer in owner-decisions.");
  assert.ok(!staleInput.hasAttribute("aria-invalid"), "the field isn't what is wrong");
  assert.equal(staleInput.value, "Ship after review.");
  assert.equal(document.activeElement, staleInput);

  // WCAG AA contrast in both themes, the field, its hint and its error included.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  const nodes = [report, ...report.querySelectorAll("*")].filter(visible);
  contrastOf(css, desc)(nodes, nodes.filter((n) => n.matches("button, input") && !n.disabled));

  await fire(buttons(stale).Cancel, "click");
  await deleting(stale, true);
  const error = report.querySelector(".decision-error");
  assert.equal(error.getAttribute("role"), "alert");
  assert.equal(error.textContent, "That decision is no longer in owner-decisions.");
  const remove = buttons(stale)["Delete decision"];
  assert.ok(((b) => !b.disabled && !b.hasAttribute("aria-disabled"))(remove));
  assert.equal(remove.textContent, "Delete decision");
  assert.equal(document.activeElement, remove);

  // The last one deleted: the decisions gone meanwhile go too, the error clears, and the list
  // says how decisions are kept.
  await deleting(rows()[0], true);
  assert.deepEqual(await listed(), []);
  assert.equal(rows().length, 0);
  assert.equal(error.textContent, "");
  const empty = report.querySelectorAll("p").filter(visible).map((p) => p.textContent);
  assert.ok(empty.includes("No decisions kept. When you decide something in a lead session, its lead proposes keeping it in your words, and it is kept here once you approve."), `${empty}`);
  assert.equal(document.activeElement, $("#run-close"));

  await fire($("#run-close"), "click");
  assert.ok(!runDialog.open);
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: owner-decisions shows each decision with when and where it was said, and edits or deletes one in place");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
