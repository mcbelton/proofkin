// Cases for picking finished plans and tasks in Tasks and clearing only those (ui/task-clear.js),
// run by tests/ui.rs: the pure helpers, then the Tasks card as the page draws it (app.js's own
// renderTasks, taskNode, planNode, $, el, api, busyButton and offerUndo, on the small fake page
// of tests/fake-page.cjs), with the agent's answers to DELETE /api/tasks played by a fake fetch.
// Clearing is recoverable (#2672): it runs at once, with no question, and offers Undo under the
// Tasks head; its button is busy meanwhile, aria-disabled and never disabled (#2670).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { app, loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------
const toasts = [];
const requests = [];
let answer = () => assert.fail("no request was expected");
let gate = Promise.resolve();
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body };
    requests.push(request);
    await gate;
    const { status = 200, body } = answer(request);
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { tasks: [], runs: [], peers: [] },
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  resumeOffer: () => ({}), resumeCardLine: () => null, icon: () => null, ICONS: {},
  resumeAnd: (words) => words.join(" and "), autoResumeEnabled: true,
  renderSquads: () => {}, loadBadge: () => null, clearTimeout, console,
  // An Undo's 10-minute window doesn't keep the test running.
  setTimeout: (fn, ms) => setTimeout(fn, ms).unref(),
  undoOffers: new Map(),
  renderMergeCard() {},
});
vm.runInContext(fs.readFileSync(path.join(ui, "plan-family.js"), "utf8"), sandbox, { filename: "plan-family.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "task-clear.js"), "utf8"), sandbox, { filename: "task-clear.js" });
const C = vm.runInContext(`({ taskClearPicked, taskClearItems, taskClearFinished, taskClearSelect, taskClearPrune,
  taskClearBody, taskClearWords, initTaskClear })`, sandbox);

mount(index, "section", 'aria-labelledby="tasks-h"');
mount(index, "dialog", 'id="confirm-dialog"');
const confirmCancel = app.split(/\r?\n/).find((line) => line.includes('$("#confirm-cancel").addEventListener'));
assert.ok(confirmCancel, "app.js wires up Cancel in the confirmation dialog");
vm.runInContext(confirmCancel, sandbox);
const wiring = app.split(/\r?\n/).find((line) => line.includes('$("#clear-tasks-btn").addEventListener'));
assert.ok(wiring, "app.js wires up Clear finished");
vm.runInContext(wiring, sandbox);
assert.match(app, /^\s+initTaskClear\(\);$/m, "app.js sets up the bar");
C.initTaskClear();

// ---------- the tasks: finished, running and waiting ones, and plans ----------
// As the agent sends them: a task that failed is one Clear finished keeps (its clear_keeps);
// `more` gives one that timed out or lost contact its state.
const going = (status) => status === "running" || status === "waiting";
const task = (id, status, more = {}) => ({
  id, status, state: status, ...(status === "failed" ? { clear_keeps: true } : {}),
  provider: "copilot", target: "local", prompt: `task ${id}`, started_ms: 1000 + id,
  finished_ms: going(status) ? undefined : 2000 + id, ...more,
});
const step = (id, plan, name, status, more = {}) => task(id, status, { plan, step: name, ...more });
const tasks = () => [
  task(1, "done"), task(2, "failed"), task(3, "cancelled"), task(4, "running"), task(5, "waiting"),
  step(10, 10, "a", "done"), step(11, 10, "b", "failed"), step(12, 10, "c", "skipped"),
  step(20, 20, "a", "done"), step(21, 20, "b", "running"),
  step(30, 30, "a", "cancelled"),
  step(40, 40, "a", "done", { for_peer: "carol" }),
];
const finished = ["task:1", "task:2", "task:3", "plan:10", "plan:30", "plan:40"];

// ---------- the helpers ----------
function helperCases() {
  const items = C.taskClearItems(tasks());
  assert.deepEqual(Array.from(items, (i) => `${i.key} ${i.status}`),
    ["task:1 done", "task:2 failed", "task:3 cancelled", "plan:10 failed", "plan:30 cancelled", "plan:40 done"],
    "finished tasks and ended plans only: not running or waiting ones, nor a plan that goes on, nor its done step");
  assert.equal(items.find((i) => i.key === "plan:40").lead, "carol");
  assert.equal(items.find((i) => i.key === "plan:10").started_ms, 1010);
  const [resumed] = C.taskClearItems([
    step(71, 70, "build", "done", { carried_from: { plan: 10 }, plan_run: { started_ms: 2000 } }),
  ]);
  assert.equal(resumed.started_ms, 2000, "the plan's start, not its carried step's");

  // Clear finished takes no work that has steps still to end (one queued or waiting to start, a
  // plan between its steps), nor a failed one, which waits for its owner or its resume (#4602).
  const kept = [
    task(90, "running", { progress: { phase: "queued" } }), step(91, 91, "a", "waiting", { paused: { waits: [{}] } }),
    step(92, 92, "a", "done"), step(93, 92, "b", "running", { progress: { waiting: "github" } }),
    step(94, 94, "a", "cancelled"), step(95, 94, "b", "waiting", { paused: { step: true } }),
    step(96, 96, "a", "done"), step(97, 96, "b", "failed", { run: "r96" }),
  ];
  assert.deepEqual(Array.from(C.taskClearFinished([...kept, task(98, "cancelled")]), (i) => i.key), ["task:98"]);

  const picked = new Set(["task:3"]);
  assert.equal(C.taskClearSelect(picked, tasks(), "failed"), 2);
  assert.deepEqual([...picked].sort(), ["plan:10", "task:2", "task:3"], "Select failed keeps what was picked");
  assert.equal(C.taskClearSelect(picked, tasks(), "failed"), 0);
  assert.equal(C.taskClearSelect(picked, tasks(), "finished"), 3);
  assert.deepEqual([...picked].sort(), [...finished].sort());

  // From the page's realm: compared as the JSON it sends.
  assert.deepEqual(JSON.parse(JSON.stringify(C.taskClearBody(new Set(["task:12", "plan:30", "task:3", "plan:10"])))),
    { plans: [10, 30], tasks: [3, 12] });
  assert.equal(C.taskClearWords(new Set(["task:1"])), "1 task");
  assert.equal(C.taskClearWords(new Set(["plan:1", "plan:2"])), "2 plans");
  assert.equal(C.taskClearWords(new Set(["plan:1", "task:2", "task:3"])), "1 plan and 2 tasks");

  // One cleared elsewhere, or that runs again, is no longer picked.
  const later = tasks().filter((t) => t.id !== 1).map((t) => (t.id === 2 ? { ...t, status: "running" } : t));
  C.taskClearPrune(picked, later);
  assert.deepEqual([...picked].sort(), ["plan:10", "plan:30", "plan:40", "task:3"]);
}

// ---------- the card ----------
const list = $("#task-list");
const bar = $("#task-clear-bar");
const box = (key) => list.querySelector(`input[data-clear="${key}"]`);
const keys = () => list.querySelectorAll("input[data-clear]").map((b) => b.getAttribute("data-clear"));
const ticked = () => list.querySelectorAll("input[data-clear]").filter((b) => b.checked)
  .map((b) => b.getAttribute("data-clear")).sort();
const statusText = () => $("#task-clear-status").textContent;
/** What the last Undo under the Tasks head says, if one shows. */
const undoText = () => {
  const offers = $("#task-clear-undo").children;
  return offers.length ? offers[offers.length - 1].children[0].textContent : null;
};
/** The agent's answer to a clear that it keeps for 10 minutes. */
const undoable = (id) => ({ cleared: id, undo_ms: 600000 });

async function tick(key, on = true) {
  const b = box(key);
  assert.ok(b, `${key} has a checkbox`);
  b.checked = on;
  b.focus();
  await fire(b, "change");
}

/// Clicks `button`, which clears at once: no question first.
async function clearing(button) {
  const done = fire(button, "click");
  assert.ok(!$("#confirm-dialog").open, "clearing is recoverable: it doesn't ask first");
  return done;
}

async function cardCases() {
  sandbox.state.tasks = tasks();
  sandbox.renderTasks();

  // Each finished card has a checkbox on its title line; running and waiting ones, a plan
  // that goes on and the steps inside a plan card have none.
  assert.deepEqual(keys().sort(), [...finished].sort());
  for (const card of list.children) {
    const top = card.querySelector(".plan-head, .task-top");
    const pick = top.children[0];
    const key = card.hasAttribute("data-plan") ? `plan:${card.getAttribute("data-plan")}` : `task:${card.getAttribute("data-task")}`;
    if (!finished.includes(key)) {
      assert.equal(card.querySelector("input[data-clear]"), null, `${key} can't be picked`);
      continue;
    }
    assert.equal(pick.localName, "label");
    assert.equal(pick.className, "task-pick");
    assert.equal(pick.children[0].getAttribute("type"), "checkbox");
    for (const inner of card.querySelectorAll(".plan-steps .task")) {
      assert.equal(inner.querySelector("input[data-clear]"), null, "a plan's steps go with their plan");
    }
  }
  // Named for screen readers: what it picks and how it ended.
  assert.equal(box("task:2").getAttribute("aria-label"), "Select task #2 (failed) to clear");
  assert.equal(box("plan:10").getAttribute("aria-label"), "Select the plan started T1010 (failed) to clear");
  assert.equal(box("plan:40").getAttribute("aria-label"), "Select the team run for carol's team step (done) to clear");
  // Nothing picked: no bar, and Clear finished is there for the done and cancelled ones.
  assert.ok(bar.hidden);
  assert.ok(!$("#clear-tasks-btn").hidden);
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), null);
  assert.equal($("#clear-tasks-btn").getAttribute("title"), null);
  assert.equal($("#clear-tasks-why").textContent, "");
  // The head counts the failed ones and offers Select failed.
  assert.equal($("#task-failed-count").textContent, "2 failed, kept until you clear them");
  assert.ok(!$("#task-failed-count").hidden);
  assert.ok(!$("#select-failed-head-btn").hidden);

  // Ticking one shows the bar with its count; the polite status says it.
  await tick("task:1");
  assert.ok(!bar.hidden);
  assert.equal($("#clear-selected-btn").textContent, "Clear selected (1)");
  assert.equal(statusText(), "1 task selected");
  assert.equal(bar.getAttribute("role"), "group");
  assert.ok(bar.getAttribute("aria-label"));
  assert.equal($("#task-clear-status").getAttribute("role"), "status");
  assert.equal($("#task-clear-error").getAttribute("role"), "alert");
  for (const b of bar.querySelectorAll("button")) assert.equal(b.getAttribute("type"), "button");
  assert.deepEqual(bar.querySelectorAll("button").map((b) => b.textContent),
    ["Select failed", "Select all finished", "Clear selected (1)"]);
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), null, "Clear finished stays");

  // The list is drawn again on every update: what was ticked stays ticked, and the focused
  // checkbox keeps focus.
  sandbox.renderTasks();
  assert.deepEqual(ticked(), ["task:1"]);
  assert.equal(document.activeElement, box("task:1"));

  // Select failed adds the failed task and the plan with a failed step.
  await fire($("#select-failed-btn"), "click");
  assert.deepEqual(ticked(), ["plan:10", "task:1", "task:2"]);
  assert.equal($("#clear-selected-btn").textContent, "Clear selected (3)");
  assert.equal(statusText(), "1 plan and 2 tasks selected");
  await fire($("#select-failed-btn"), "click");
  assert.equal(statusText(), "No other failed plans or tasks to select.", "it says why nothing changed");
  sandbox.renderTasks();
  assert.equal(statusText(), "No other failed plans or tasks to select.", "a redraw doesn't say it again");

  // Clear selected clears only those at once, with Undo under the Tasks head; busy meanwhile,
  // it says so and keeps the focus.
  let open;
  gate = new Promise((resolve) => { open = resolve; });
  answer = (r) => {
    assert.equal(r.method, "DELETE");
    assert.equal(r.path, "/api/tasks");
    assert.deepEqual(JSON.parse(r.body), { plans: [10], tasks: [1, 2] });
    const gone = new Set([1, 2, 10, 11, 12]);
    return { body: { cleared: 5, tasks: tasks().filter((t) => !gone.has(t.id)), undo: undoable("c1") } };
  };
  $("#clear-selected-btn").focus();
  const cleared = clearing($("#clear-selected-btn"));
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal($("#clear-selected-btn").textContent, "Clearing…");
  assert.equal($("#clear-selected-btn").getAttribute("aria-disabled"), "true", "the button is busy while it clears");
  assert.ok(!$("#clear-selected-btn").disabled, "never disabled");
  assert.equal(document.activeElement, $("#clear-selected-btn"), "it keeps the focus");
  await fire($("#clear-selected-btn"), "click");
  open();
  await cleared;
  gate = Promise.resolve();
  assert.equal(requests.length, 1, "a click while it clears sends nothing");
  assert.deepEqual(keys().sort(), ["plan:30", "plan:40", "task:3"], "the others stay");
  assert.ok(list.querySelector('[data-task="4"]') && list.querySelector('[data-plan="20"]'), "running ones stay");
  assert.ok(bar.hidden, "nothing is picked any more");
  assert.equal(document.activeElement, $("#tasks-h"), "focus stays in the panel");
  assert.equal(undoText(), "Cleared 1 plan and 2 tasks: Undo brings it back for 10 minutes.");
  assert.ok(!toasts.some((t) => t.includes("Cleared")), "not in a toast");
  assert.equal(statusText(), "");

  // A refusal shows in the agent's words, by the button, and keeps the picks.
  sandbox.state.tasks = tasks().filter((t) => ![1, 2, 10, 11, 12].includes(t.id));
  await tick("task:3");
  const refusal = "task #3 hasn't finished: only finished plans and tasks can be cleared";
  answer = () => ({ status: 409, body: { error: refusal } });
  await clearing($("#clear-selected-btn"));
  assert.equal($("#task-clear-error").textContent, refusal);
  assert.deepEqual(ticked(), ["task:3"]);
  assert.ok(!bar.hidden);
  assert.equal($("#clear-selected-btn").getAttribute("aria-disabled"), null);
  assert.equal($("#clear-selected-btn").textContent, "Clear selected (1)");
  assert.equal(document.activeElement, $("#clear-selected-btn"));
  // Changing the picks clears the error.
  await fire($("#select-finished-btn"), "click");
  assert.equal($("#task-clear-error").textContent, "");
  assert.deepEqual(ticked(), ["plan:30", "plan:40", "task:3"]);
  assert.equal(statusText(), "2 plans and 1 task selected");

  // Unticking the last one hides the bar.
  for (const key of ["plan:30", "plan:40", "task:3"]) await tick(key, false);
  assert.ok(bar.hidden);
  assert.equal(C.taskClearPicked.size, 0);

  // Clear finished still clears the finished ones (none of those left failed), sending no
  // list, and what was picked goes.
  await tick("plan:30");
  const running = tasks().filter((t) => [4, 5, 20, 21].includes(t.id));
  answer = (r) => {
    assert.equal(r.method, "DELETE");
    assert.equal(r.body, undefined, "Clear finished names nothing: the agent clears them all");
    return { body: { cleared: 3, tasks: running, undo: undoable("c2") } };
  };
  await clearing($("#clear-tasks-btn"));
  assert.deepEqual(keys(), []);
  assert.ok(bar.hidden);
  assert.equal(C.taskClearPicked.size, 0);
  assert.ok(list.querySelector('[data-plan="20"] [data-task="20"]'), "a plan that goes on keeps its done step");
  assert.equal(undoText(), "Cleared 3 finished tasks; failed, timed-out and lost-contact ones stay: Undo brings it back for 10 minutes.");
  assert.equal($("#task-clear-undo").children.length, 2, "each clear has its own Undo");
}

// ---------- a plan and the runs that resume it ----------
// Plan 50 stopped, 60 resumed it and stopped too, and 70 resumed 60 and finished: one family.
// Plan 80 stopped and 90, which resumes it, still runs.
const family = () => [
  step(50, 50, "a", "done", { run: "r50" }), step(51, 50, "b", "failed", { run: "r50" }),
  step(60, 60, "a", "done", { run: "r60", resumes: "r50" }), step(61, 60, "b", "failed", { run: "r60", resumes: "r50" }),
  step(70, 70, "a", "done", { run: "r70", resumes: "r60" }), step(71, 70, "b", "done", { run: "r70", resumes: "r60" }),
  step(80, 80, "a", "failed", { run: "r80" }),
  step(90, 90, "a", "running", { resumes: "r80" }),
];

async function familyCases() {
  // One item for the family, done as its newest run is, with all its plans; none for a
  // family whose newest run goes on, though its first run ended.
  const items = C.taskClearItems(family());
  assert.deepEqual(JSON.parse(JSON.stringify(items.map((i) => [i.key, i.status, i.plans]))),
    [["plan:50", "done", [50, 60, 70]]]);
  const picked = new Set();
  assert.equal(C.taskClearSelect(picked, family(), "failed"), 0, "the family ended done: plan 50's failure was taken up");
  assert.equal(C.taskClearSelect(picked, family(), "finished"), 1);
  assert.deepEqual(JSON.parse(JSON.stringify(C.taskClearBody(picked, family()))), { plans: [50, 60, 70], tasks: [] });
  assert.equal(C.taskClearWords(picked), "1 plan");

  // One card a family, its resumes inside it; one checkbox, on the outer card.
  sandbox.state.tasks = family();
  sandbox.renderTasks();
  assert.deepEqual(list.children.map((c) => c.getAttribute("data-plan")), ["80", "50"]);
  assert.ok(list.querySelector('[data-plan="50"] .plan-children [data-plan="60"] .plan-children [data-plan="70"]'));
  assert.ok(list.querySelector('[data-plan="80"] .plan-children [data-plan="90"]'));
  assert.deepEqual(keys(), ["plan:50"]);
  assert.equal(box("plan:50").getAttribute("aria-label"),
    "Select the plan started T1050 with the 2 runs that resume it (done) to clear");
  assert.equal(list.querySelector('[data-plan="60"]').querySelector(".task-pick"), null);
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), null);
  // Plan 80 failed and 90 resumes it: it has no checkbox, and its title line no note; once
  // something is selected, the bar says why it isn't and where to clear it.
  assert.equal(list.querySelector('[data-plan="80"] .task-pick'), null);
  assert.doesNotMatch(list.querySelector('[data-plan="80"] .plan-head').textContent, /clear it with that run/);
  const kept = $("#task-clear-kept");
  assert.ok(bar.hidden, "nothing selected: no bar");
  assert.equal(kept.textContent, "Plan 80 is resumed in plan 90: clear it with that run.");

  // Clear selected takes the family together.
  await tick("plan:50");
  assert.ok(!bar.hidden);
  assert.ok(!kept.hidden);
  assert.equal(kept.textContent, "Plan 80 is resumed in plan 90: clear it with that run.");
  assert.equal(statusText(), "1 plan selected");
  // An agent that can't bring them back (no undo in its answer) offers no Undo: a toast says it.
  answer = (r) => {
    assert.deepEqual(JSON.parse(r.body), { plans: [50, 60, 70], tasks: [] });
    return { body: { cleared: 6, tasks: family().filter((t) => t.id >= 80), undo: null } };
  };
  const offers = $("#task-clear-undo").children.length;
  await clearing($("#clear-selected-btn"));
  assert.deepEqual(keys(), []);
  assert.equal(toasts.at(-1), "Cleared 1 plan");
  assert.equal($("#task-clear-undo").children.length, offers, "no Undo it can't keep");
  // Nothing left is finished: a stopped run whose resume goes on isn't. Clear finished stays,
  // aria-disabled (never disabled), and says why, as its tooltip and its accessible description;
  // pressed, it sends nothing.
  const why = "Nothing finished to clear: plans that run, wait or are being resumed stay";
  const clear = $("#clear-tasks-btn");
  assert.ok(!clear.hidden, "Clear finished stays in the head");
  assert.equal(clear.getAttribute("aria-disabled"), "true");
  assert.ok(!clear.disabled);
  assert.equal(clear.getAttribute("title"), why);
  assert.equal(document.getElementById(clear.getAttribute("aria-describedby")).textContent, why);
  const sent = requests.length;
  await clearing(clear);
  assert.equal(requests.length, sent, "nothing to clear: nothing is sent");
  assert.ok($("#task-failed-count").hidden, "nothing failed can be cleared");
  assert.ok($("#select-failed-head-btn").hidden);
}

// ---------- failed work stays until it is picked ----------
// Task 2 and plan 10 failed, and so did plan 60, which resumed failed plan 50.
const failedOnly = () => [
  task(2, "failed"), task(4, "running"),
  step(10, 10, "a", "done"), step(11, 10, "b", "failed"),
  step(50, 50, "a", "failed", { run: "r50" }), step(60, 60, "a", "failed", { run: "r60", resumes: "r50" }),
];
const failedKeys = ["plan:10", "plan:50", "task:2"];

async function failedCases() {
  // When every finished item failed, Clear finished has nothing to clear and is disabled; the
  // head counts the failed ones, and its Select failed picks them, showing the bar.
  assert.deepEqual(Array.from(C.taskClearItems(failedOnly()), (i) => i.status), ["failed", "failed", "failed"]);
  assert.equal(C.taskClearFinished(failedOnly()).length, 0);
  sandbox.state.tasks = failedOnly();
  sandbox.renderTasks();
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), "true", "nothing but failed work is finished");
  assert.ok(!$("#clear-tasks-btn").hidden);
  assert.deepEqual(keys().sort(), failedKeys);
  assert.equal($("#task-failed-count").textContent, "3 failed, kept until you clear them");
  assert.ok(bar.hidden);
  await fire($("#select-failed-head-btn"), "click");
  assert.ok(!bar.hidden, "Select failed shows the bar");
  assert.deepEqual(ticked(), failedKeys, "and ticks the failed ones' checkboxes");
  for (const key of failedKeys) await tick(key, false);
  assert.ok(bar.hidden);

  // It shows once a done or cancelled item can go: a task, a plan, or a family whose newest run
  // is done though an earlier one failed.
  const more = {
    "task:1": [task(1, "done")],
    "task:3": [task(3, "cancelled")],
    "plan:30": [step(30, 30, "a", "cancelled")],
    "plan:70": [step(70, 70, "a", "failed", { run: "r70" }), step(80, 80, "a", "done", { run: "r80", resumes: "r70" })],
  };
  for (const [key, extra] of Object.entries(more)) {
    const all = [...failedOnly(), ...extra];
    assert.deepEqual(Array.from(C.taskClearFinished(all), (i) => i.key), [key]);
    sandbox.state.tasks = all;
    sandbox.renderTasks();
    assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), null, `${key} can go`);
  }

  // Clear finished clears at once, saying in its Undo that the failed ones (and any that timed
  // out or lost contact) stay; afterwards only
  // they are left, and the button is aria-disabled.
  const before = [...failedOnly(), task(1, "done"), step(30, 30, "a", "cancelled")];
  sandbox.state.tasks = before;
  sandbox.renderTasks();
  answer = (r) => {
    assert.equal(r.body, undefined);
    return { body: { cleared: 2, tasks: failedOnly(), undo: undoable("c3") } };
  };
  await clearing($("#clear-tasks-btn"));
  assert.deepEqual(keys().sort(), failedKeys, "the failed ones stay");
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), "true");
  assert.equal(undoText(), "Cleared 2 finished tasks; failed, timed-out and lost-contact ones stay: Undo brings it back for 10 minutes.");
  assert.equal($("#undo-status").textContent, undoText(), "said once in a polite status");

  // Undo asks the agent to bring them back. A refusal shows by the Undo, in its words, and the
  // Undo stays; once it is brought back the cards are again, and the Undo goes.
  const offer = $("#task-clear-undo").querySelector('[data-undo="tasks:c3"]');
  assert.ok(offer, "the Undo names the clear it takes back");
  const late = "these tasks can't be brought back: cleared tasks can be for 10 minutes";
  answer = (r) => {
    assert.equal(r.method, "POST");
    assert.equal(r.path, "/api/tasks/restore");
    assert.deepEqual(JSON.parse(r.body), { cleared: "c3" });
    return { status: 404, body: { error: late } };
  };
  await fire(offer, "click");
  assert.equal(offer.parentNode.querySelector(".form-error").textContent, late);
  assert.ok($("#task-clear-undo").querySelector('[data-undo="tasks:c3"]'), "the Undo stays");
  assert.equal(offer.getAttribute("aria-disabled"), null, "not busy once it is refused");
  answer = (r) => {
    assert.deepEqual(JSON.parse(r.body), { cleared: "c3" });
    return { body: { restored: 2, tasks: before } };
  };
  offer.focus();
  await fire(offer, "click");
  assert.equal($("#task-clear-undo").querySelector('[data-undo="tasks:c3"]'), null, "the Undo goes");
  assert.deepEqual(keys().sort(), [...failedKeys, "plan:30", "task:1"].sort(), "they are back");
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), null);
  assert.equal(document.activeElement, $("#tasks-h"), "focus goes to the panel, not lost");
  assert.equal($("#undo-status").textContent, "Cleared 2 finished tasks; failed, timed-out and lost-contact ones stay: undone.");
  sandbox.state.tasks = failedOnly();
  sandbox.renderTasks();

  // Picked, failed ones go: Select failed, then Clear selected.
  await tick("task:2");
  await fire($("#select-failed-btn"), "click");
  assert.deepEqual(ticked(), failedKeys);
  answer = (r) => {
    assert.deepEqual(JSON.parse(r.body), { plans: [10, 50, 60], tasks: [2] });
    return { body: { cleared: 4, tasks: failedOnly().filter((t) => t.id === 4) } };
  };
  await clearing($("#clear-selected-btn"));
  assert.deepEqual(keys(), []);
}

// ---------- Failed, Timed out and Lost contact (#3118) ----------
// One task each that ended Failed, Timed out and Lost contact, and a plan whose newest run
// timed out, as the agent sends them: the older status says failed of all of them, their
// state tells them apart, and clear_keeps says Clear finished keeps each.
const closedSet = () => [
  task(1, "done"),
  task(2, "failed"),
  task(6, "failed", { state: "timed_out" }),
  task(7, "failed", { state: "lost_contact" }),
  step(10, 10, "a", "done"), step(11, 10, "b", "failed", { state: "timed_out" }),
];
const keptKeys = ["plan:10", "task:2", "task:6", "task:7"];

async function closedSetCases() {
  assert.deepEqual(Array.from(C.taskClearItems(closedSet()), (i) => `${i.key} ${i.status} ${i.keeps}`), [
    "task:1 done false", "task:2 failed true", "task:6 timed_out true", "task:7 lost_contact true",
    "plan:10 timed_out true",
  ]);
  // Clear finished keeps all three alike, and the plan, as the agent does: only the done task goes.
  assert.deepEqual(Array.from(C.taskClearFinished(closedSet()), (i) => i.key), ["task:1"]);
  sandbox.state.tasks = closedSet();
  sandbox.renderTasks();
  assert.deepEqual(keys().sort(), ["task:1", ...keptKeys].sort());
  assert.equal(box("task:6").getAttribute("aria-label"), "Select task #6 (timed out) to clear");
  assert.equal(box("task:7").getAttribute("aria-label"), "Select task #7 (lost contact) to clear");

  // The count and Select failed say Failed and cover only the Failed task, as its chip does.
  assert.equal($("#task-failed-count").textContent, "1 failed, kept until you clear them");
  assert.ok(!$("#select-failed-head-btn").hidden);
  await fire($("#select-failed-head-btn"), "click");
  assert.deepEqual(ticked(), ["task:2"], "Select failed ticks the Failed task only");
  assert.equal(C.taskClearSelect(new Set(), closedSet(), "failed"), 1);
  await tick("task:2", false);
  assert.ok(bar.hidden);

  // Clear finished sends no body, and afterwards the kept ones are left, with nothing more it
  // would clear.
  answer = (r) => {
    assert.equal(r.method, "DELETE");
    assert.equal(r.body, undefined);
    return { body: { cleared: 1, tasks: closedSet().filter((t) => t.id !== 1), undo: undoable("c9") } };
  };
  await clearing($("#clear-tasks-btn"));
  assert.deepEqual(keys().sort(), keptKeys);
  assert.equal(undoText(), "Cleared 1 finished task; failed, timed-out and lost-contact ones stay: Undo brings it back for 10 minutes.",
    "the Undo names all it keeps, not only the Failed ones");
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), "true", "the page would clear none of them");
  assert.equal($("#task-failed-count").textContent, "1 failed, kept until you clear them");
}

(async () => {
  helperCases();
  await cardCases();
  await familyCases();
  await failedCases();
  await closedSetCases();
  console.log("ok: finished plans and tasks are picked and cleared at once with an Undo that brings them back, the others stay, Clear finished clears the done and cancelled ones and keeps the failed, timed-out and lost-contact ones as the agent says (clear_keeps), aria-disabled with the reason when it has nothing to clear and busy while it clears, the head counts the Failed ones only and Select failed picks only them, a resumed plan says where, and a plan clears with its resumes");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
