// Cases for Delete topic in a knowledge topic's dialog, run by tests/ui.rs against alice's own
// web UI: the Health and Knowledge sections, the run dialog and the confirmation dialog of
// ui/index.html on a small fake page (tests/fake-page.cjs), with the page's own code from
// ui/app.js (openTopic, deleteTopic, loadOps, confirmDialog, api...), calling the real
// endpoints. tests/ui.rs gives alice the knowledge topics onboarding, payments-release and
// plan-lessons (two lessons), and the stand-in topics pay (payments-release) and start
// (onboarding and payments-release).
//
//   node tests/kb_topic.test.cjs http://127.0.0.1:PORT TOKEN
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: kb_topic.test.cjs BASE_URL TOKEN");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const found = (re) => {
  const match = re.exec(app);
  assert.ok(match, `app.js has ${re}`);
  return match[0];
};
const code = [statement("const andList ="), statement("let shownTopic")];
// The buttons app.js wires up when the page starts: Close in the run dialog, Cancel in the
// confirmation.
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
  // The topic's text as the page shows it is Edit / Preview's concern (md_preview.test.cjs).
  markdownShown: { topic: (text) => sandbox.el("div", { class: "md", text }) },
  stamp: (ms) => new Date(ms).toISOString(),
  console,
  Intl,
});
mount(index, "section", 'class="runs-panel" aria-labelledby="health-h"');
mount(index, "section", 'class="runs-panel" aria-labelledby="kb-h"');
for (const id of ["run-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
vm.runInContext(`"use strict";\n${code.join("\n")}`, sandbox, { filename: "app.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "m365.js"), "utf8"), sandbox, { filename: "m365.js" });
const page = vm.runInContext("({ loadOps, openTopic })", sandbox);

const guarded = app.slice(0, app.indexOf("]) guardDialog($(id));")).split("for (const id of [").at(-1);
for (const id of ["#run-dialog", "#confirm-dialog"]) {
  assert.ok(guarded.includes(`"${id}"`), `app.js guards ${id}`);
  sandbox.guardDialog($(id));
}

const runDialog = $("#run-dialog");
const remove = $("#run-delete-topic");
const error = $("#run-delete-error");
// What each line shows: its button's words (its description is read, not shown), or the empty
// list's.
const listed = () => $("#kb-list").querySelectorAll("li").map((li) => (li.querySelector("button") ?? li).textContent);
const tick = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
};

/// What the endpoint answers for `method path`, as JSON, with its status.
async function raw(method, p) {
  const res = await fetch(base + p, { method, headers: { Authorization: `Bearer ${token}` } });
  return { status: res.status, body: await res.json() };
}

/// Opens the knowledge topic `name` from its line in the Knowledge list: its button is named by
/// what it shows, and its description says who it is shared with (each topic here is new, so
/// its own peers').
async function open(name) {
  const line = $("#kb-list").querySelectorAll("button").find((b) => b.querySelector(".task-title")?.textContent === name);
  assert.ok(line, `the Knowledge list has ${name}: ${listed()}`);
  assert.equal(line.getAttribute("aria-label"), null);
  assert.equal($(`#${line.getAttribute("aria-describedby")}`).textContent, "Open knowledge topic, shared with your own peers");
  line.focus();
  await fire(line, "click");
  assert.ok(runDialog.open, `${name} opens`);
  assert.equal($("#run-h").textContent, `Knowledge: ${name}`);
  assert.ok(!remove.hidden, "Delete topic shows");
  assert.equal(remove.textContent, "Delete topic");
  assert.equal(remove.getAttribute("type"), "button");
  assert.ok(remove.className.split(" ").includes("danger"), "Delete topic looks destructive");
  assert.equal(error.textContent, "");
}

/// Presses Delete topic and answers the confirmation (`yes` deletes), checking what it says:
/// its title names the topic and its body includes each of `says`. While the request runs,
/// the button is disabled and says so.
async function deleting(name, yes, says) {
  remove.focus();
  const done = remove.onclick();
  const confirm = $("#confirm-dialog");
  assert.ok(confirm.open, "it asks first");
  assert.equal($("#confirm-h").textContent, `Delete topic ${name}?`);
  assert.equal($("#confirm-ok").textContent, "Delete topic");
  assert.equal(document.activeElement, $("#confirm-cancel"), "a destructive confirmation starts on Cancel");
  const body = $("#confirm-body").textContent;
  for (const words of says) assert.ok(body.includes(words), `${words}\nnot in: ${body}`);
  if (!yes) {
    await fire($("#confirm-cancel"), "click");
    await done;
    assert.equal(document.activeElement, remove, "focus goes back to Delete topic");
    return body;
  }
  confirm.returnValue = "ok";
  confirm.close();
  await tick();
  assert.ok(((b) => b.getAttribute("aria-disabled") === "true" && !b.disabled)(remove), "Delete topic is busy while it deletes, keeping its focus (#2670)");
  assert.equal(remove.textContent, "Deleting…");
  await done;
  return body;
}

async function run() {
  await page.loadOps({ refresh: true });
  assert.deepEqual(listed(), ["onboarding", "payments-release", "plan-lessons"].map((n) => `${n}Own peers${sandbox.state.knowledge.find((k) => k.name === n).chars} chars`));

  // The confirmation names the topic, its size and the stand-in topics answering from it;
  // Cancel deletes nothing.
  const release = (await raw("GET", "/api/kb/payments-release")).body;
  await open("payments-release");
  const pay = "The stand-in topic pay answers from it and has nothing else to answer from: it then only takes messages until you change it.";
  const start = "The stand-in topic start also answers from it, and keeps answering from the rest of what it has.";
  const said = await deleting("payments-release", false, [`It holds ${release.chars} characters`, pay, start]);
  assert.ok(said.includes("Run reports stay as they were."), said);
  assert.equal((await raw("GET", "/api/kb/payments-release")).status, 200, "Cancel deleted it");
  assert.ok(runDialog.open);

  // Deleting closes the dialog, says what became of the stand-in topic, and the list redraws
  // without the topic, with focus on the panel's main action.
  await deleting("payments-release", true, [pay]);
  assert.equal((await raw("GET", "/api/kb/payments-release")).status, 404, "it is deleted");
  assert.ok(!runDialog.open, "the dialog closes");
  assert.ok(remove.hidden && ((b) => !b.disabled && !b.hasAttribute("aria-disabled"))(remove));
  assert.equal(toasts.at(-1), "Deleted topic payments-release: the stand-in topic pay only takes messages until you change it");
  assert.ok(!listed().some((line) => line.startsWith("payments-release")), `${listed()}`);
  assert.equal(listed().length, 2);
  assert.equal(document.activeElement, $("#kb-import-btn"), "focus goes to Import, its row gone");

  // A topic gone meanwhile: the error shows in the dialog, in the server's words, and the
  // button is back. start now has nothing but onboarding.
  await open("onboarding");
  const gone = await raw("DELETE", "/api/kb/onboarding");
  assert.equal(gone.status, 200);
  const nothingElse = "The stand-in topic start answers from it and has nothing else to answer from";
  await deleting("onboarding", true, [nothingElse]);
  const missing = await raw("DELETE", "/api/kb/onboarding");
  assert.equal(missing.status, 404);
  assert.equal(error.textContent, missing.body.error);
  assert.equal(error.getAttribute("role"), "alert");
  assert.ok(runDialog.open, "the dialog stays open");
  assert.ok(((b) => !b.disabled && !b.hasAttribute("aria-disabled"))(remove));
  assert.equal(remove.textContent, "Delete topic");
  assert.equal(document.activeElement, remove);
  await fire($("#run-close"), "click");
  assert.ok(!runDialog.open);

  // plan-lessons keeps Delete lesson for each lesson, and gets Delete topic too, which counts
  // the lessons left.
  await page.loadOps({ refresh: true });
  await open("plan-lessons");
  const lessons = $("#run-report").querySelectorAll("button").filter((b) => b.textContent === "Delete lesson");
  assert.equal(lessons.length, 2, "Delete lesson for each lesson");
  const first = lessons[0].onclick ? lessons[0].onclick() : null;
  assert.ok(first, "Delete lesson works as before");
  assert.equal($("#confirm-h").textContent, "Delete this lesson?");
  $("#confirm-dialog").returnValue = "ok";
  $("#confirm-dialog").close();
  await first;
  assert.equal($("#run-report").querySelectorAll("button").filter((b) => b.textContent === "Delete lesson").length, 1);
  assert.ok(!remove.hidden, "Delete topic still shows");
  await deleting("plan-lessons", true, ["It holds 1 planning lesson,"]);
  assert.equal(toasts.at(-1), "Deleted topic plan-lessons");
  assert.equal((await raw("GET", "/api/kb/plan-lessons")).status, 404);
  assert.ok(!runDialog.open);
  assert.equal(listed().length, 1, `${listed()}`);
  assert.ok(listed()[0].startsWith("Nothing yet."), "the empty list says how to fill it");
  assert.equal(toasts.filter((t) => t.startsWith("error")).length, 0, `${toasts}`);
  console.log("ok: Delete topic confirms with the size and the stand-in topics, deletes, and redraws the list");
}

run().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
