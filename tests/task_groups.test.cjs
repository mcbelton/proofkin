// Cases for Tasks grouped by status, with its filters and sorts and the find bar on top
// (ui/task-groups.js, #2498, #4602), run by tests/ui.rs: the pure helpers, then the Tasks pane as
// ui/index.html has it, drawn by app.js's own renderTasks, taskNode and planNode on the small fake
// page of tests/fake-page.cjs, in a window whose address and storage the test plays, with the
// agent's answers to DELETE /api/tasks played by a fake fetch.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount } = require("./fake-page.cjs");
const { app, loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
// Noon, 31 January 2025, by the machine's own clock (Ended before today is by local days).
const NOW = new Date(2025, 0, 31, 12, 0).getTime();
const MINUTE = 60e3;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

// ---------- the page ----------
const toasts = [];
const requests = [];
let answer = () => assert.fail("no request was expected");
const sandbox = Object.assign(loadApp({}, statement("const relative")), {
  document, Node, HTMLElement: Element, URLSearchParams,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    const request = { method: options.method ?? "GET", path: p, body: options.body };
    requests.push(request);
    const { status = 200, body: answered } = answer(request);
    return { ok: status < 400, status, statusText: "", json: async () => answered };
  },
  toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
  state: { tasks: [], runs: [], peers: [], mergeFreeze: null },
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(), waitRequests: new Map(),
  mergeReleases: new Set(),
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
for (const file of ["plan-family.js", "task-clear.js", "pane-filter.js", "pane-find.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const G = vm.runInContext(`({ taskGroupOf, taskGroupItems, taskGroupSplit, taskGroupCount, taskGroupsKey,
  taskGroupCollapsed, taskGroupsLoad, taskGroupsSave, taskGroupsInit, taskGroupsShown, paneFind, initTaskClear,
  taskGroupsReveal, taskGroupPlace, setFind: (f) => { paneFindOnPage = f; } })`, sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));

mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
mount(index, "dialog", 'id="confirm-dialog"');
for (const wiring of ['$("#confirm-cancel").addEventListener', '$("#clear-tasks-btn").addEventListener']) {
  const line = app.split(/\r?\n/).find((l) => l.includes(wiring));
  assert.ok(line, `app.js has ${wiring}`);
  vm.runInContext(line, sandbox);
}
G.initTaskClear();

/** Storage as the browser's localStorage. */
function fakeStorage() {
  const map = new Map();
  return {
    map,
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

/** A window whose address and history the test plays; its timers never run (they only say
 * the toolbar's and the find's status lines, which tests/pane_filter and pane_find test). */
function fakeWindow(hash = "") {
  const win = {
    location: { hash, pathname: "/", search: "" },
    history: {
      replaceState(_, __, url) {
        win.location.hash = url.startsWith("#") ? url : "";
      },
    },
    addEventListener() {},
    setTimeout: () => 0,
    clearTimeout() {},
  };
  return win;
}

// ---------- the work: each status, kinds, peers, repositories, priorities ----------
const going = (status) => status === "running" || status === "waiting";
// A task that failed is, as the agent sends it, one Clear finished keeps (its clear_keeps).
const task = (id, status, more = {}) => ({
  id, status, ...(status === "failed" ? { clear_keeps: true } : {}),
  provider: "copilot", target: "local", prompt: `task ${id}`, started_ms: NOW - 2 * HOUR + id * MINUTE,
  finished_ms: going(status) ? undefined : NOW - HOUR + id * MINUTE, ...more,
});
const step = (id, plan, name, status, more = {}) => task(id, status, { plan, step: name, ...more });
const TASKS = () => [
  task(1, "done", { started_ms: NOW - DAY - HOUR, finished_ms: NOW - DAY }),
  task(2, "failed"),
  task(3, "running", { target: "carol" }),
  task(4, "running", { progress: { phase: "queued" } }),
  task(5, "done", { chat: { target: "local", provider: "copilot" } }),
  task(6, "running", { paused: { step: true } }),
  task(7, "waiting", { approval_wait: { kind: "answer", owner: true } }),
  task(8, "cancelled", { via: "Develop" }),
  task(9, "failed", { target: "carol" }),
  // Plan 10 failed, and plan 20, which resumes it, runs: one card, in Running.
  step(10, 10, "a", "done", { run: "r10", via: "Schedule", shape: { repo: "acme/app" }, plan_run: { priority: "high" } }),
  step(11, 10, "b", "failed", {
    run: "r10", via: "Schedule", plan_run: { priority: "high" },
    pull: { number: 5, url: "https://github.com/acme/app/pull/5" },
  }),
  step(20, 20, "b", "running", { run: "r20", resumes: "r10", via: "Schedule", plan_run: { priority: "high" } }),
  step(30, 30, "a", "done", { via: "Inbox", target: "bob", squad: "qa", shape: { repo: "acme/web" }, plan_run: { priority: "low" } }),
  step(40, 40, "a", "running", { paused: { merge: true }, progress: { waiting: "merge" }, plan_run: { priority: "urgent" } }),
  step(50, 50, "a", "waiting", { paused: { waits: [{ blocked: true }] }, plan_run: { priority: "low" } }),
  step(60, 60, "a", "waiting", { progress: { waiting: "plans" } }),
];
const NEEDS = ["plan:50", "plan:40", "task:9", "task:7", "task:6", "task:2"];
const RUNNING = ["plan:10", "task:3"];
const NOT_STARTED = ["plan:60", "task:4"];
const DONE = ["plan:30", "task:5"];
const CANCELLED = ["task:8"];
const EARLIER = ["task:1"];

// ---------- the helpers ----------
function helperCases() {
  const s = (status, more = {}) => ({ status, ...more });
  const cases = [
    [[s("failed")], "needs"],
    [[s("done"), s("failed")], "needs"],
    [[s("running", { paused: { step: true } })], "needs"],
    [[s("waiting", { paused: { plan: true } })], "needs"],
    // A held merge needs its owner only once it is due (#4575): not before its step starts or
    // opens its pull request, nor while a round, CI or a review goes on.
    [[s("running"), s("waiting", { paused: { merge: true } })], "running"],
    [[s("done"), s("waiting", { paused: { merge: true } })], "waiting"],
    [[s("running", { paused: { merge: true }, progress: { phase: "pull_request", text: "fixing CI" } })], "running"],
    [[s("running", { paused: { merge: true }, progress: { phase: "pull_request", waiting: "github", ci: "pending" } })], "waiting"],
    [[s("running", { paused: { merge: true }, progress: { phase: "pull_request", waiting: "merge" } })], "needs"],
    [[s("running", { progress: { phase: "pull_request", waiting: "merge" } })], "waiting"],
    // Nor while a sign-off holds it too, which the server's state says.
    [[s("running", { state: "waiting", paused: { merge: true }, progress: { waiting: "merge" } })], "waiting"],
    [[s("running", { state: "needs_you", paused: { merge: true }, progress: { waiting: "merge" } })], "needs"],
    // What the Needs you strip lists of a step still going is in the group too.
    [[s("running", { progress: { waiting: "merge", merge_left: true } })], "needs"],
    [[s("running", { progress: { waiting: "merge", merge_owner: true } })], "needs"],
    [[s("running", { progress: { waiting: "person" } })], "needs"],
    [[s("running", { progress: { waiting: "retry", retry: true } })], "needs"],
    [[s("running", { progress: { waiting: "retry" } })], "waiting"],
    // Another reason still counts while the held merge isn't due.
    [[s("waiting", { paused: { merge: true, step: true } })], "needs"],
    [[s("running", { paused: { merge: true }, progress: { waiting: "person", needs: { cause: "resolve the review" } } })], "needs"],
    [[s("waiting", { progress: { phase: "peer_paused" } })], "needs"],
    // One waiting for the offline peer that holds its branch goes on once that is back (#4013).
    [[s("done"), s("waiting", { progress: { phase: "peer_paused", waiting: "holder" } })], "waiting"],
    [[s("waiting", { progress: { phase: "peer_paused", waiting: "upgrade" } })], "not-started"], // #4163
    [[s("waiting", { approval_wait: { kind: "answer", owner: true } })], "needs"],
    // One waiting for its owner to approve sharing knowledge with its peer, before it is sent;
    // once it runs, a sign-off is its peer's owner's.
    [[s("waiting", { progress: { phase: "queued", waiting: "signoff" } })], "needs"],
    [[s("done"), s("waiting", { progress: { phase: "queued", waiting: "signoff" } })], "needs"],
    [[s("running"), s("waiting", { progress: { phase: "queued", waiting: "signoff" } })], "needs"],
    [[s("running", { progress: { phase: "pull_request", waiting: "signoff" } })], "waiting"],
    [[s("waiting", { paused: { waits: [{ blocked: true }] } })], "needs"],
    [[s("waiting", { paused: { waits: [{ files: ["src/a.rs"] }] } })], "not-started"],
    [[s("running")], "running"],
    [[s("done"), s("running"), s("waiting")], "running"],
    [[s("running", { progress: { waiting: "github" } })], "waiting"],
    [[s("waiting", { approval_wait: { kind: "answer", owner: false } })], "waiting"],
    // Not started until a step has (#4602): one sent to its peer and queued there hasn't, though
    // it says when it was sent; one that waits for its next slot after an attempt has.
    [[s("waiting"), s("waiting")], "not-started"],
    [[s("running", { progress: { phase: "queued" }, card: { started_ms: 1, attempts: 3 } })], "not-started"],
    [[s("running", { progress: { waiting: "folder" } })], "not-started"],
    [[s("done"), s("running", { progress: { phase: "queued" } })], "waiting"],
    // Nothing runs while the connection to its peer is lost: it waits if it had started.
    [[s("running", { progress: { phase: "reconnecting" }, card: { started_ms: 1 } })], "not-started"],
    [[s("running", { progress: { phase: "reconnecting" }, card: { started_ms: 1, ran: true } })], "waiting"],
    [[s("running", { progress: { phase: "reconnecting" } }), s("running")], "running"],
    [[s("running", { progress: { phase: "queued" }, card: { attempt: 2, attempts: 3 } })], "waiting"],
    [[s("waiting", { redo: { round: 2 } })], "waiting"],
    [[s("cancelled"), s("waiting")], "not-started"],
    // A cancelled step had started only if its peer worked on it, not once it was sent.
    [[s("cancelled", { card: { started_ms: 1, ran: true } }), s("waiting")], "waiting"],
    [[s("cancelled", { card: { started_ms: 1 } }), s("waiting")], "not-started"],
    // A pull request step queued for its next round has, as its earlier work ran.
    [[s("running", { progress: { phase: "queued" }, card: { kind: "pr", started_ms: 1, ran: true } })], "waiting"],
    [[s("running", { progress: { phase: "queued" }, card: { kind: "pr", started_ms: 1 } })], "not-started"],
    // Done says every step is; a pause it ended with needs no one.
    [[s("done"), s("done")], "done"],
    [[s("done"), s("cancelled")], "cancelled"],
    [[s("cancelled"), s("skipped")], "cancelled"],
    [[s("done", { paused: { step: true } })], "done"],
    // A failed step of a run still going that is tried again with no one asking leaves Needs
    // you; one whose resume is only offered stays (#2961).
    [[s("failed", { retry: { kind: "automatic" } }), s("running")], "running"],
    [[s("failed", { retry: { kind: "queued" }, card: { ran: true } }), s("waiting")], "waiting"],
    [[s("failed", { retry: { kind: "offer" } }), s("running")], "needs"],
    [[s("failed", { retry: { kind: "automatic" } }), s("failed"), s("running")], "needs"],
  ];
  for (const [steps, group] of cases) assert.equal(G.taskGroupOf(steps), group, JSON.stringify(steps));
  // A resumed run that waits to start has started, as its earlier run did, listed or cleared.
  const resuming = s("waiting", { run: "r2", resumes: "r1" });
  for (const ran of [{ card: { ran: true } }, { card: { attempt: 1 } }, { evidence: "verified" }, { pull: { number: 7 } }]) {
    assert.equal(G.taskGroupOf([resuming], [s("failed", { run: "r1", ...ran }), resuming]), "waiting", JSON.stringify(ran));
  }
  // It failed unsent, or sent and refused: its peer never came back from an upgrade.
  for (const card of [undefined, { kind: "model", peer: "w1", started_ms: 1, attempts: 3, failure: "w1 went away" }]) {
    assert.equal(G.taskGroupOf([resuming], [s("failed", { run: "r1", card }), resuming]), "not-started");
  }
  assert.equal(G.taskGroupOf([resuming]), "waiting");
  assert.equal(G.taskGroupOf([resuming], [s("cancelled", { run: "r1" }), resuming]), "not-started");
  // Its earlier run was cancelled while queued at its peer: sent, never started.
  const queued = s("cancelled", { run: "r1", card: { kind: "model", started_ms: 1, attempts: 3 } });
  assert.equal(G.taskGroupOf([resuming], [queued, resuming]), "not-started");

  const items = G.taskGroupItems(TASKS(), [], NOW);
  const split = G.taskGroupSplit(items);
  assert.deepEqual(plain(Object.fromEntries(Object.entries(split).map(([k, v]) => [k, v.map((i) => i.key)]))),
    { needs: NEEDS, running: RUNNING, waiting: [], "not-started": NOT_STARTED, done: DONE, failed: [],
      cancelled: CANCELLED, "ended-earlier": EARLIER });
  const item = (key) => plain(items.find((i) => i.key === key));
  // A family: all its runs' steps, grouped and counted by its newest run.
  assert.deepEqual(item("plan:10").steps.map((t) => t.id), [10, 11, 20]);
  assert.deepEqual(item("plan:10").newest.map((t) => t.id), [20]);
  assert.deepEqual([item("plan:10").done, item("plan:10").total], [0, 1]);
  assert.deepEqual(item("plan:10").kinds, ["plan", "schedule"]);
  assert.deepEqual(item("plan:10").repos, ["acme/app"]);
  assert.deepEqual(item("plan:10").has, ["pull"]);
  assert.equal(item("plan:10").priority, "high");
  assert.deepEqual(item("plan:30").kinds, ["plan", "inbox"]);
  assert.deepEqual(item("plan:30").on, ["bob", "squad:qa"]);
  assert.deepEqual(item("plan:40").has, ["held"]);
  assert.deepEqual(item("task:8").kinds, ["task", "lead"]);
  assert.deepEqual(item("task:5").kinds, ["chat"]);
  assert.equal(item("task:5").priority, null, "a task has no priority");
  assert.equal(item("plan:60").priority, "normal");
  // Ended before today is by the local day: a minute after midnight is today.
  const midnight = new Date(2025, 0, 31).getTime();
  const at = (finished) => G.taskGroupItems([task(1, "done", { finished_ms: finished })], [], NOW)[0].group;
  assert.equal(at(midnight - 1), "ended-earlier");
  assert.equal(at(midnight + MINUTE), "done");
  // Work an agent restart cut off ended when it was restored, not when it started.
  const cutOff = (stopped) => ({ started_ms: midnight - 10 * MINUTE, finished_ms: undefined, stopped_ms: stopped });
  const restored = (tasks) => G.taskGroupItems(tasks, [], NOW)[0].group;
  assert.equal(restored([task(1, "cancelled", cutOff(midnight + 10 * MINUTE))]), "cancelled");
  assert.equal(restored([task(1, "cancelled", cutOff(midnight - MINUTE))]), "ended-earlier");
  assert.equal(restored([step(1, 1, "a", "done", { finished_ms: midnight - 5 * MINUTE }),
    step(2, 1, "b", "cancelled", cutOff(midnight + 10 * MINUTE))]), "cancelled");

  assert.equal(G.taskGroupCount(5, 5), "5");
  assert.equal(G.taskGroupCount(2, 5), "2 of 5");

  // What is collapsed: only Ended before today by default; only what differs is kept.
  const storage = fakeStorage();
  const key = G.taskGroupsKey("work");
  assert.equal(key, "proofkin-task-groups:work");
  assert.equal(G.taskGroupCollapsed({}, "ended-earlier"), true);
  assert.equal(G.taskGroupCollapsed({}, "running"), false);
  assert.equal(G.taskGroupsSave(storage, key, { running: true, "ended-earlier": true }), true);
  assert.deepEqual(JSON.parse(storage.map.get(key)), { running: true });
  assert.deepEqual(plain(G.taskGroupsLoad(storage, key)), { running: true });
  G.taskGroupsSave(storage, key, { running: false, "ended-earlier": true });
  assert.equal(storage.map.has(key), false, "the defaults leave nothing");
  storage.map.set(key, JSON.stringify({ running: "yes", ended: true, needs: true }));
  assert.deepEqual(plain(G.taskGroupsLoad(storage, key)), { needs: true }, "what isn't a group's state is dropped");
  storage.map.set(key, "[1]");
  assert.deepEqual(plain(G.taskGroupsLoad(storage, key)), {});
  const blocked = { getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); } };
  assert.deepEqual(plain(G.taskGroupsLoad(blocked, key)), {});
  assert.equal(G.taskGroupsSave(blocked, key, { running: true }), false);
}

// ---------- the pane ----------
const list = () => $("#task-list");
const toggle = (id) => list().querySelector(`[data-group-toggle="${id}"]`);
const countOf = (id) => toggle(id).querySelector(".count").textContent;
const classes = (n) => (n.getAttribute("class") ?? "").split(/\s+/);
const keyOf = (c) => (c.hasAttribute("data-plan") ? `plan:${c.getAttribute("data-plan")}` : `task:${c.getAttribute("data-task")}`);
/** The cards group `id` shows (not those the find hides). */
const cards = (id) => $(`#task-group-${id}`).children
  .filter((c) => !classes(c).includes("empty") && !classes(c).includes("pane-find-miss"))
  .map(keyOf);
const groups = () => list().children.map((g) => g.getAttribute("data-group"));
/** Every card shown, group by group. */
const shown = () => groups().flatMap(cards);

/** Tasks opened at address `hash`, with `storage`: its toolbar and find made again. */
function open(hash = "", storage = fakeStorage(), profile = "work") {
  const win = fakeWindow(hash);
  // Pages big enough to draw every card: what these cases check is where each card goes.
  G.taskGroupsInit({ win, storage, profile, now: () => NOW, page: 100 });
  // Drawn again, the list is found in again, as the browser's MutationObserver makes the find do:
  // the cards it draws only while the find is on are counted then (#3184).
  const find = G.paneFind({ win, storage, profile, now: () => NOW, onChange: () => {
    sandbox.renderTasks();
    find.refresh();
  } });
  G.setFind(find);
  sandbox.state.tasks = TASKS();
  sandbox.renderTasks();
  return { win, storage, find };
}

async function groupCases() {
  const { storage } = open();
  assert.ok(!$("#task-filter-host").hidden, "the toolbar shows over the list");
  assert.ok($("#task-filter-host #tasks-filter"), "the toolbar is the section's");
  const open6 = ["needs", "running", "not-started", "done", "cancelled", "ended-earlier"];
  assert.deepEqual(groups(), open6, "the groups with work, in order");
  assert.deepEqual(open6.map(cards), [NEEDS, RUNNING, NOT_STARTED, DONE, CANCELLED, []],
    "each status in its group, newest first; a collapsed one draws none (#3184)");
  assert.ok($('#task-group-running [data-plan="10"] .plan-children [data-plan="20"]'), "a family stays one card");
  assert.deepEqual(open6.map(countOf), ["6", "2", "2", "2", "1", "1 done"]);
  assert.match($('[data-task="8"]').textContent, /asked by a lead session/);
  // An ended plan's steps are drawn as its Steps list opens (#3184).
  for (const steps of list().querySelectorAll("details.plan-steps")) steps.drawSteps?.();
  assert.match($('[data-plan="10"]').textContent, /started by a schedule/);
  assert.match($('[data-plan="30"]').textContent, /started by the Inbox/);

  // Each group: a heading with a button that says whether it is open and what it opens.
  for (const id of open6) {
    const b = toggle(id);
    const collapsed = id === "ended-earlier";
    assert.equal(b.localName, "button");
    assert.equal(b.getAttribute("type"), "button");
    assert.equal(b.parentNode.localName, "h3");
    assert.equal(b.getAttribute("aria-expanded"), String(!collapsed), "only Ended before today starts collapsed");
    assert.equal(b.getAttribute("aria-controls"), `task-group-${id}`);
    assert.equal(Boolean($(`#task-group-${id}`).hidden), collapsed);
  }
  assert.deepEqual(open6.map((id) => toggle(id).textContent),
    ["Needs you 6", "Running 2", "Not started 2", "Done 2", "Cancelled 1", "Ended before today 1 done"]);

  // Collapsing: kept in storage, through every redraw; the toggle keeps the focus.
  toggle("running").focus();
  await fire(toggle("running"), "click");
  assert.equal(toggle("running").getAttribute("aria-expanded"), "false");
  assert.ok($("#task-group-running").hidden);
  assert.deepEqual(JSON.parse(storage.map.get("proofkin-task-groups:work")), { running: true });
  sandbox.renderTasks();
  assert.ok($("#task-group-running").hidden, "a redraw keeps it collapsed");
  assert.equal(document.activeElement, toggle("running"), "and the focus on its toggle");
  await fire(toggle("ended-earlier"), "click");
  assert.ok(!$("#task-group-ended-earlier").hidden);
  assert.deepEqual(cards("ended-earlier"), EARLIER, "its cards are drawn as it expands");
  assert.deepEqual(JSON.parse(storage.map.get("proofkin-task-groups:work")), { running: true, "ended-earlier": false });
  open("", storage);
  assert.ok($("#task-group-running").hidden, "kept when the page opens again");
  assert.ok(!$("#task-group-ended-earlier").hidden);
  open("", storage, "home");
  assert.ok(!$("#task-group-running").hidden, "another profile keeps its own");
  assert.ok($("#task-group-ended-earlier").hidden);
  // What an older page kept of its Ended group, collapsed, hides none of what ended (#4602).
  const older = fakeStorage();
  older.map.set("proofkin-task-groups:work", JSON.stringify({ ended: true, "ended-earlier": false }));
  open("", older);
  assert.deepEqual(shown(), [...NEEDS, ...RUNNING, ...NOT_STARTED, ...DONE, ...CANCELLED, ...EARLIER]);

  // Live updates move a card to its new group; a family follows its newest run.
  open();
  const later = (changes) => TASKS().map((t) => (changes[t.id] ? { ...t, ...changes[t.id] } : t));
  sandbox.state.tasks = later({ 20: { status: "failed", finished_ms: NOW }, 3: { status: "done", finished_ms: NOW } });
  sandbox.renderTasks();
  assert.deepEqual(cards("needs"), ["plan:50", "plan:40", "plan:10", "task:9", "task:7", "task:6", "task:2"]);
  assert.deepEqual(groups(), ["needs", "not-started", "done", "cancelled", "ended-earlier"], "an empty group isn't shown");
  assert.deepEqual(cards("done"), ["plan:30", "task:5", "task:3"]);
  sandbox.state.tasks = later({ 20: { status: "done", finished_ms: NOW } });
  sandbox.renderTasks();
  assert.deepEqual(cards("done"), ["plan:30", "plan:10", "task:5"], "the resumed plan is done: so is its family");

  // Nothing at all: no groups and no toolbar.
  sandbox.state.tasks = [];
  sandbox.renderTasks();
  assert.ok($("#task-filter-host").hidden);
  assert.deepEqual(list().children.map((c) => classes(c)[0]), ["empty"]);
}

/** Every group at once (#4602), each with what the issue names for it; then the filter, a link,
 * Select failed and Clear finished on them. */
async function eightGroupCases() {
  const pull = { number: 7, url: "https://github.com/acme/app/pull/7" };
  const wait = { wait: "plan 41", text: "Waiting for plan 41 to finish" };
  const ago = { started_ms: NOW - DAY - HOUR, finished_ms: NOW - DAY };
  const work = () => [
    // Ended before today: two done, one failed whose work a later plan did, one cancelled.
    task(101, "done", ago), task(102, "done", ago), task(103, "cancelled", ago),
    step(104, 104, "a", "failed", { ...ago, run: "r104" }),
    // Failed, nothing following it: its owner decides.
    step(110, 110, "a", "failed", { run: "r110" }),
    // Failed with its automatic resume queued, and failed with its work done by a later plan.
    step(120, 120, "a", "done", { run: "r120" }), step(121, 120, "b", "failed", { run: "r120" }),
    step(130, 130, "a", "failed", { run: "r130" }),
    task(140, "running"),
    // Its code is done, its pull request waits on GitHub.
    step(150, 150, "edit", "done"),
    step(151, 150, "ship", "running", { pull_request: true, progress: { phase: "pull_request", waiting: "github", ci: "pending", pull } }),
    // It waits for another plan before its first step.
    step(160, 160, "edit", "waiting", { paused: { waits: [wait] } }), step(161, 160, "ship", "waiting"),
    step(170, 170, "a", "done"), step(171, 170, "b", "done"),
    task(180, "cancelled"),
  ];
  const queued = [{ run: "r120", due_unix: NOW / 1000 + 600, try_number: 1, tries: 3, reason: "the peer went away" }];
  const by = { run: "r170", plan: 170, pulls: [] };
  const superseded = ["r104", "r130"].map((id) => ({ id, by, issues: [] }));
  const draw = (hash = "", storage = undefined) => {
    const opened = open(hash, storage);
    Object.assign(sandbox.state, { tasks: work(), autoResumes: queued, runSuperseded: superseded });
    sandbox.renderTasks();
    return opened;
  };
  const want = {
    needs: ["plan:110"], running: ["task:140"], waiting: ["plan:150"], "not-started": ["plan:160"],
    done: ["plan:170"], failed: ["plan:130", "plan:120"], cancelled: ["task:180"],
    "ended-earlier": ["plan:104", "task:103", "task:102", "task:101"],
  };
  const expanded = () => {
    const storage = fakeStorage();
    storage.map.set(G.taskGroupsKey("work"), JSON.stringify({ "ended-earlier": false }));
    return storage;
  };
  draw("", expanded());
  assert.deepEqual(groups(), Object.keys(want));
  assert.deepEqual(Object.fromEntries(groups().map((id) => [id, cards(id)])), want);
  assert.match($("#task-group-not-started #plan-160 .plan-waits").textContent, /Waiting for plan 41 to finish/,
    "it says what it waits for");
  assert.equal(toggle("ended-earlier").textContent, "Ended before today 2 done, 1 failed, 1 cancelled");

  // The automatic resume no longer queued (called off, or its tries used up): the owner decides.
  sandbox.state.autoResumes = [];
  sandbox.renderTasks();
  assert.deepEqual([cards("needs"), cards("failed")], [["plan:120", "plan:110"], ["plan:130"]]);

  // The Status filter offers each group; an older link's Ended shows all that ended.
  const choices = document.querySelectorAll('#tasks-filter [data-param="is"]');
  assert.deepEqual(choices.map((b) => [b.getAttribute("data-chip"), b.textContent]), [
    ["needs", "Needs you"], ["running", "Running"], ["waiting", "Waiting"], ["not-started", "Not started"],
    ["done", "Done"], ["failed", "Failed"], ["cancelled", "Cancelled"], ["ended-earlier", "Ended before today"],
  ]);
  for (const [id, keys] of Object.entries(want)) {
    draw(`#tasks?is=${id}`, expanded());
    assert.deepEqual(shown(), keys, `is=${id}`);
  }
  draw("#tasks?is=needs&is=ended", expanded());
  assert.deepEqual(shown(), [...want.needs, ...want.done, ...want.failed, ...want.cancelled, ...want["ended-earlier"]]);
  draw("#tasks?kind=plan");
  assert.equal(countOf("ended-earlier"), "1 of 4: 1 failed", "what shows of it, by outcome");
  draw("#tasks?is=done");
  assert.equal(countOf("ended-earlier"), "0 of 4");

  // A link to a card opens its group, whichever it is.
  draw();
  for (const [id, keys] of Object.entries(want)) {
    if (toggle(id).getAttribute("aria-expanded") === "true") await fire(toggle(id), "click");
    assert.ok($(`#task-group-${id}`).hidden);
    G.taskGroupsReveal(keys.at(-1));
    assert.ok(!$(`#task-group-${id}`).hidden, `${id} opens`);
    assert.equal(keyOf(document.activeElement), keys.at(-1));
  }

  // Select failed picks the failed cards, in Needs you, Failed and Ended before today alike.
  draw("", expanded());
  await fire($("#select-failed-head-btn"), "click");
  const ticked = () => document.querySelectorAll("#task-list input[data-clear]").filter((b) => b.checked)
    .map((b) => b.getAttribute("data-clear"));
  assert.deepEqual(ticked(), ["plan:110", "plan:130", "plan:120", "plan:104"]);
  // Clear finished takes what is done or cancelled, whichever day it ended; what goes on, waits
  // or needs its owner stays, and so do the failed ones.
  assert.deepEqual(plain(sandbox.taskClearFinished(sandbox.state.tasks)).map((i) => i.key),
    ["task:101", "task:102", "task:103", "plan:170", "task:180"]);
  // Drawn without them, what was picked goes.
  sandbox.state.tasks = [];
  sandbox.renderTasks();
  Object.assign(sandbox.state, { autoResumes: [], runSuperseded: [] });
}

/** A plan whose merge is held moves to Needs you as the merge comes due, and Merge held finds it
 * all along (#4575). */
function heldMergeCases() {
  const pull = { number: 7, url: "https://github.com/acme/app/pull/7" };
  const ship = (status, progress) => step(71, 70, "ship", status, {
    pull_request: true, paused: { merge: { by: "you", at_ms: NOW } }, ...(progress ? { progress } : {}),
  });
  const ready = { phase: "pull_request", waiting: "merge", pull, ready_pull_request: { ...pull, head: "abc" } };
  open("#tasks?has=held");
  for (const [edit, held, group, why] of [
    ["running", ship("waiting"), "running", "no pull request yet"],
    ["done", ship("running", { phase: "pull_request", waiting: "github", ci: "pending", pull }), "waiting", "its CI runs"],
    ["done", { ...ship("running", ready), state: "waiting" }, "waiting", "a sign-off holds it too"],
    ["done", { ...ship("running", ready), state: "needs_you" }, "needs", "ready to merge"],
  ]) {
    sandbox.state.tasks = [step(70, 70, "edit", edit), held, task(72, "running")];
    sandbox.renderTasks();
    assert.deepEqual(shown(), ["plan:70"], `Merge held finds it: ${why}`);
    assert.deepEqual(cards(group), ["plan:70"], `in ${group}: ${why}`);
  }
}

async function overlapCases() {
  open();
  const work = { plan: 4269, task: 4271, step: "ship", resumes_plan: 4102, peer: "belton-devbox2",
    status: "running check clippy (2 of 3)", running: true, stuck: false };
  const wait = { wait: "#4170", text: "Waiting for #4170 to merge: both change app.rs", files: ["app.rs"] };
  const draw = (work) => {
    sandbox.state.tasks = [
      step(4104, 4102, "ship", "failed", { run: "original" }),
      step(4118, 4117, "edit", "waiting", { paused: { waits: [{ ...wait, work }] } }),
      step(4271, 4269, "ship", "running", {
        resumes: "original", target: work.peer, pull_request: true,
        card: { continuing_pull: { number: 4170, url: "https://github.com/acme/app/pull/4170" } },
        progress: { text: work.status, ...(work.stuck ? { waiting: "person" } : {}) },
      }),
    ];
    sandbox.renderTasks();
  };
  const line = (group) => {
    const p = $(`#task-group-${group} #plan-4117 .plan-waits`);
    assert.ok(p, `the plan is in ${group}`);
    assert.deepEqual(p.querySelectorAll("button").map((b) => b.textContent), ["Not a real overlap", "Start without waiting"]);
    return p;
  };
  draw(work);
  const family = G.taskGroupItems(sandbox.state.tasks).find((item) => item.id === 4102);
  assert.ok(family.has.includes("pull"));
  assert.ok(family.repos.includes("acme/app"));
  assert.ok(sandbox.paneFindTaskRecord(family.newest[0]).pr.includes(4170));
  await fire(toggle("running"), "click");
  const moving = line("not-started");
  assert.ok(moving.textContent.includes(wait.text));
  assert.ok(moving.textContent.includes(`Plan 4269's ship step (it resumed plan 4102) runs on belton-devbox2: ${work.status}`));
  const link = moving.querySelector("a");
  assert.equal(link.getAttribute("href"), "#task-4271");
  assert.equal(link.textContent, "Plan 4269's ship step");
  await fire(link, "click");
  assert.ok(!$("#task-group-running").hidden);
  assert.equal(document.activeElement, $("#task-4271"));

  for (const [why, status] of [
    ["The step needs a person", "2 unresolved conversations"],
    ["The step failed with no resume", "check failed"],
    ["The owner needs to merge it", "ready"],
    ["Waiting for a sign-off", "ready"],
  ]) {
    draw({ ...work, running: false, stuck: true, why, status });
    const stuck = line("needs");
    assert.ok(stuck.textContent.includes(`on belton-devbox2: ${status} · ${why}`));
    assert.equal(stuck.querySelector("a").getAttribute("href"), "#task-4271");
    assert.equal($("#task-group-not-started #plan-4117"), null);
  }
  draw(work);
  assert.ok(line("not-started").textContent.includes(work.status));
}

async function filterCases() {
  // Each filter, from a shared link: the cards it shows, group by group.
  const filters = [
    ["is=needs", NEEDS],
    ["is=running&is=not-started", [...RUNNING, ...NOT_STARTED]],
    ["is=ended", [...DONE, ...CANCELLED, ...EARLIER]],
    ["kind=plan", ["plan:50", "plan:40", "plan:10", "plan:60", "plan:30"]],
    ["kind=task", ["task:9", "task:7", "task:6", "task:2", "task:3", "task:4", "task:8", "task:1"]],
    ["kind=chat", ["task:5"]],
    ["kind=lead", ["task:8"]],
    ["kind=inbox", ["plan:30"]],
    ["kind=schedule", ["plan:10"]],
    ["kind=lead&kind=inbox", ["plan:30", "task:8"]],
    ["on=carol", ["task:9", "task:3"]],
    ["on=squad%3Aqa", ["plan:30"]],
    ["repo=acme%2Fapp", ["plan:10"]],
    ["repo=acme%2Fweb&repo=acme%2Fapp", ["plan:10", "plan:30"]],
    ["priority=urgent", ["plan:40"]],
    ["priority=low", ["plan:50", "plan:30"]],
    ["priority=normal", ["plan:60"]],
    ["has=pull", ["plan:10"]],
    ["has=held", ["plan:40"]],
    ["is=needs&kind=task&on=carol", ["task:9"]],
    ["on=nobody", []],
  ];
  // Ended before today expanded: a collapsed group draws no cards (#3184).
  const expanded = () => {
    const storage = fakeStorage();
    storage.map.set(G.taskGroupsKey("work"), JSON.stringify({ "ended-earlier": false }));
    return storage;
  };
  for (const [query, want] of filters) {
    open(`#tasks?${query}`, expanded());
    assert.deepEqual(shown(), want, query);
  }

  // The open filters' chips are the peers, squads and repositories the work has.
  open();
  const chips = (param) => document.querySelectorAll(`#tasks-filter [data-param="${param}"]`)
    .map((b) => `${b.getAttribute("data-chip")}=${b.textContent}`);
  assert.deepEqual(chips("on"), ["bob=bob", "carol=carol", "squad:qa=Squad qa", "local=This agent"]);
  assert.deepEqual(chips("repo"), ["acme/app=acme/app", "acme/web=acme/web"]);
  assert.deepEqual(chips("kind").map((c) => c.split("=")[1]),
    ["Plans", "Single tasks", "Chat questions", "Started by a lead", "Started by the Inbox", "Started by a schedule"]);
  assert.deepEqual(document.querySelectorAll("#tasks-filter [data-group]").map((g) => [g.getAttribute("data-group"),
    $(`#${g.getAttribute("aria-labelledby")}`).textContent]),
  [["is", "Status"], ["kind", "Kind"], ["on", "Runs on"], ["repo", "Repository"], ["priority", "Priority"], ["has", "Pull request"]]);
  assert.ok($("#tasks-filter-more [data-group=\"kind\"]"), "the rest are under More filters");
  assert.ok(!$("#tasks-filter-more").open);

  // A chip pressed: the counts say how many of each group show; a group it empties says why.
  const chip = (param, value) => $(`#tasks-filter [data-param="${param}"][data-chip="${value}"]`);
  chip("on", "carol").focus();
  await fire(chip("on", "carol"), "click");
  assert.deepEqual(shown(), ["task:9", "task:3"]);
  assert.deepEqual(groups().map(countOf), ["1 of 6", "1 of 2", "0 of 2", "0 of 2", "0 of 1", "0 of 1"]);
  assert.equal($("#task-group-not-started").children[0].textContent, "None shown: the filters or the find hide them.");
  assert.equal(document.activeElement, chip("on", "carol"), "the chip keeps the focus");
  assert.equal($("#tasks-filter-more-summary").textContent, "More filters (1 on)");
  // A peer on whose work has gone keeps its chip, to turn it off.
  sandbox.state.tasks = TASKS().filter((t) => t.target !== "carol");
  sandbox.renderTasks();
  assert.equal(chip("on", "carol").getAttribute("aria-pressed"), "true");
  assert.deepEqual(shown(), []);
  await fire(chip("on", "carol"), "click");
  assert.equal(chip("on", "carol"), null, "turned off, it goes");
  // Kept: More filters opens on what it holds that is on.
  const { storage } = open("#tasks?repo=acme%2Fweb");
  assert.ok($("#tasks-filter-more").open);
  open("", storage);
  assert.deepEqual(shown(), ["plan:30"], "kept in storage");

  // Sorts, within each group.
  const sorts = [
    ["newest", NEEDS, DONE],
    ["oldest", ["task:2", "task:6", "task:7", "task:9", "plan:40", "plan:50"], ["task:5", "plan:30"]],
    ["active", ["task:9", "task:2", "plan:50", "plan:40", "task:7", "task:6"], ["plan:30", "task:5"]],
    ["priority", ["plan:40", "task:9", "task:7", "task:6", "task:2", "plan:50"], ["task:5", "plan:30"]],
    ["progress", NEEDS, DONE],
    ["plan", ["plan:40", "plan:50", "task:9", "task:7", "task:6", "task:2"], DONE],
  ];
  assert.deepEqual(document.querySelectorAll("#tasks-filter-sort option").map((o) => o.textContent),
    ["Newest started", "Oldest started", "Recently active", "Priority", "Most progress", "Plan number"]);
  for (const [sort, needs, done] of sorts) {
    open(`#tasks?sort=${sort}`);
    assert.deepEqual([cards("needs"), cards("done")], [needs, done], sort);
  }
  // A plan further along comes first, though a newer one stands beside it.
  open("#tasks?sort=progress");
  sandbox.state.tasks = [
    step(90, 90, "a", "done"), step(91, 90, "b", "running"), step(92, 92, "a", "running"), step(93, 92, "b", "waiting"),
  ];
  sandbox.renderTasks();
  assert.deepEqual(cards("running"), ["plan:90", "plan:92"], "most progress first");
}

async function findCases() {
  // The find applies on top of the filters: the counts and what is shown say so.
  const { find } = open();
  find.set("plan:30");
  assert.deepEqual(shown(), ["plan:30"]);
  assert.deepEqual(groups().map(countOf), ["0 of 6", "0 of 2", "0 of 2", "1 of 2", "0 of 1", "0 of 1"]);
  const placeholder = (id) => $(`#task-group-${id}`).children.find((c) => classes(c).includes("empty"))?.textContent;
  assert.equal(placeholder("needs"), "None shown: the filters or the find hide them.", "a group the find empties says why");
  assert.equal(placeholder("done"), undefined, "a group with a card shown has no placeholder");
  assert.equal($('#pane-find-sections [data-section="tasks"]').textContent, "Tasks 1 of 14", "the find counts the cards");
  assert.deepEqual([...G.taskGroupsShown()], ["plan:30"]);
  open("#tasks?kind=task&q=plan%3A30");
  assert.deepEqual(shown(), [], "the find and the filters both apply");
  open("#tasks?q=carol");
  assert.deepEqual(shown(), ["task:9", "task:3"], "a card's own words");
  find.set("");
  open();
  assert.equal(G.taskGroupsShown(), null, "nothing hidden: nothing to scope");

  // Clear finished and Select failed act on the cards shown, and say what the rest are. Clear
  // finished clears at once, with an Undo that names what stays hidden (#2672).
  open("#tasks?q=plan%3A30");
  assert.equal($("#clear-tasks-why").textContent, "Clears the 1 finished shown; 3 more are hidden and stay");
  assert.equal($("#task-failed-count").textContent, "2 failed hidden");
  assert.ok($("#select-failed-head-btn").hidden, "no failed one shown to select");
  answer = (r) => {
    assert.equal(r.method, "DELETE");
    assert.deepEqual(JSON.parse(r.body), { plans: [30], tasks: [] }, "only the one shown");
    return { body: { cleared: 1, tasks: TASKS().filter((t) => t.plan !== 30), undo: { cleared: "c1", undo_ms: 600000 } } };
  };
  await fire($("#clear-tasks-btn"), "click");
  assert.ok(!$("#confirm-dialog").open, "recoverable: it doesn't ask first");
  assert.equal(requests.length, 1);
  assert.equal($("#task-clear-undo").querySelector('[data-undo="tasks:c1"]').parentNode.children[0].textContent,
    "Cleared the 1 plan shown; 3 more finished are hidden and stay: Undo brings it back for 10 minutes.");
  assert.deepEqual(["done", "cancelled"].map(countOf), ["0 of 1", "0 of 1"], "the hidden ones stay, still hidden by the find");
  assert.ok($('#task-group-cancelled [data-task="8"]') && $('#task-group-done [data-task="5"]'));

  open("#tasks?on=carol");
  assert.equal($("#task-failed-count").textContent, "1 failed, kept until you clear them; 1 more failed hidden");
  assert.equal($("#clear-tasks-why").textContent, "Nothing finished is shown: 4 are hidden");
  assert.equal($("#clear-tasks-btn").getAttribute("aria-disabled"), "true");
  await fire($("#clear-tasks-btn"), "click");
  assert.equal(requests.length, 1, "nothing finished shown: nothing is sent");
  await fire($("#select-failed-head-btn"), "click");
  assert.deepEqual(document.querySelectorAll("#task-list input[data-clear]").filter((b) => b.checked)
    .map((b) => b.getAttribute("data-clear")), ["task:9"], "only the failed one shown");
  assert.equal($("#task-clear-status").textContent, "1 shown selected. 1 more failed is hidden, not selected.");
  await fire($("#select-failed-btn"), "click");
  assert.equal($("#task-clear-status").textContent,
    "No other failed plans or tasks shown to select. 1 more failed is hidden, not selected.");
}

async function scheduleRevealCases() {
  const show = async () => {
    sandbox.renderSchedules([{ name: "daily", when: "every 1h", steps: 1, plan: "b @local Read README.md",
      enabled: true, running: true, last_status: "running", last_run_unix: NOW / 1000, live_plan_id: 20 }]);
    const button = $("#schedule-list").querySelectorAll("button").find((b) => b.textContent === "Show in Tasks");
    assert.ok(button);
    await fire(button, "click");
  };
  open();
  await fire(toggle("running"), "click");
  assert.ok($("#task-group-running").hidden);
  await show();
  assert.ok(!$("#task-group-running").hidden);
  assert.equal(document.activeElement, $("#plan-20"), "the live run, not its family's first plan");

  // Run now answered first. Wait for the task event, not a separate plan lookup.
  sandbox.state.tasks = TASKS().filter((t) => t.plan !== 20);
  sandbox.renderTasks();
  sandbox.live().paused = true;
  toasts.length = 0;
  await show();
  assert.deepEqual(toasts, ["Resume live updates to see this plan in Tasks."]);
  sandbox.live().paused = false;
  const timer = sandbox.setTimeout;
  let retry;
  sandbox.setTimeout = (fn) => { retry = fn; };
  toasts.length = 0;
  await show();
  sandbox.setTimeout = timer;
  assert.deepEqual(toasts, []);
  assert.equal(typeof retry, "function");
  sandbox.state.tasks = TASKS();
  sandbox.renderTasks();
  retry();
  assert.equal(document.activeElement, $("#plan-20"));

  open("#tasks?is=needs");
  await show();
  assert.equal($("#task-reveal").hidden, false);
  assert.equal($("#task-reveal-text").textContent, "Plan 20 is hidden by the filters or the find.");
  assert.equal(document.activeElement, $("#task-reveal-clear"));
  await fire($("#task-reveal-clear"), "click");
  assert.equal(document.activeElement, $("#plan-20"));
}

async function revealCases() {
  // Where a card is: its group, and whether it is hidden.
  const items = G.taskGroupItems(TASKS(), [], NOW);
  const place = (key, shown = null) => {
    const p = G.taskGroupPlace(items, shown, key);
    return p && { key: p.item.key, hidden: p.hidden, group: p.item.group };
  };
  assert.deepEqual(place("task:1"), { key: "task:1", hidden: false, group: "ended-earlier" });
  assert.deepEqual(place("task:11"), { key: "plan:10", hidden: false, group: "running" }, "a step: its plan's card");
  assert.deepEqual(place("plan:20"), { key: "plan:10", hidden: false, group: "running" }, "a run: its family's card");
  assert.deepEqual(place("task:3", new Set(["task:9"])), { key: "task:3", hidden: true, group: "running" });
  assert.equal(place("plan:99"), null);

  // A link to a card in a collapsed group (Show its task in the Plans view, Ask again): the
  // group holding it expands, and stays so, and it has the focus.
  const { storage } = open();
  assert.ok($("#task-group-ended-earlier").hidden);
  sandbox.showStep(1);
  assert.ok(!$("#task-group-ended-earlier").hidden);
  assert.equal(toggle("ended-earlier").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, $('[data-task="1"]'));
  assert.deepEqual(JSON.parse(storage.map.get("proofkin-task-groups:work")), { "ended-earlier": false });
  sandbox.renderTasks();
  assert.ok(!$("#task-group-ended-earlier").hidden, "kept open");
  // A run in its family's card, its group collapsed: Resumed in plan 20 goes to it, and the
  // address stays the pane's.
  await fire(toggle("running"), "click");
  assert.ok($("#task-group-running").hidden);
  const resumed = await fire(sandbox.planResumedLink({ plan: 20, run: "r20", text: "plan 20" }), "click");
  assert.equal(resumed.defaultPrevented, true);
  assert.ok(!$("#task-group-running").hidden);
  assert.equal(document.activeElement, $("#plan-20"));

  // Hidden by a filter (Ask again with Needs you on): a note says so, its Clear has the focus,
  // and nothing claims the card is gone; Clear clears the filters and shows the card.
  const toasted = toasts.length;
  const filtered = open("#tasks?is=needs");
  sandbox.showStep(3);
  assert.equal($("#task-reveal").hidden, false);
  assert.equal($("#task-reveal-text").textContent, "Task #3 is hidden by the filters or the find.");
  assert.equal($("#task-reveal-clear").textContent, "Clear");
  assert.equal($("#task-reveal-clear").getAttribute("aria-describedby"), "task-reveal-text");
  assert.equal(document.activeElement, $("#task-reveal-clear"));
  assert.equal(toasts.length, toasted);
  await fire($("#task-reveal-clear"), "click");
  assert.equal($("#task-reveal").hidden, true);
  assert.equal(filtered.win.location.hash, "#tasks", "the filters gone from the address");
  assert.equal(shown().length, 13, "all but Ended before today's, collapsed and so not drawn (#3184)");
  assert.equal(document.activeElement, $('[data-task="3"]'));
  // The note goes once the card shows by itself.
  open("#tasks?is=needs");
  sandbox.showStep(3);
  sandbox.state.tasks = TASKS().map((t) => (t.id === 3 ? { ...t, status: "failed", finished_ms: NOW } : t));
  sandbox.renderTasks();
  assert.equal($("#task-reveal").hidden, true);

  // Hidden by the find: Clear clears it too.
  const { find } = open("#tasks?q=carol");
  G.taskGroupsReveal("plan:20");
  assert.equal($("#task-reveal-text").textContent, "Plan 20 is hidden by the filters or the find.");
  await fire($("#task-reveal-clear"), "click");
  assert.equal(find.query, "");
  assert.equal(document.activeElement, $("#plan-20"));
  assert.equal($("#task-reveal").hidden, true);

  // Not in Tasks at all: said so, or the link's own way (Resumed in: the run).
  open();
  G.taskGroupsReveal("plan:99");
  assert.equal(toasts.at(-1), "error: Plan 99 isn't in Tasks any more");
  let gone = 0;
  G.taskGroupsReveal("plan:99", () => { gone += 1; });
  assert.equal(gone, 1);
}

/** What a card says fits its group (#4602): what a Not started plan waits for in one phrase, what
 * a Waiting step waits for, when a Failed run's automatic resume starts or what superseded it, and
 * nothing that says an ended or unstarted card waits, started or wants something done. Drawn with
 * the page's own words for resumes and statuses, which the other cases stand in for. */
function wordCases() {
  const stubs = ["resumeOffer", "resumeCardLine", "resumeAnd", "taskStatusText", "stepMovable"].map((name) => [name, sandbox[name]]);
  sandbox.stepMovable = () => false;
  for (const file of ["plan-text.js", "resume.js"]) {
    vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
  }
  sandbox.taskStatusText = loadApp({}).taskStatusText;
  const github = (kind, number) => ({ number, url: `https://github.com/acme/app/${kind}/${number}` });
  const draw = (...tasks) => {
    sandbox.state.tasks = tasks;
    sandbox.renderTasks();
  };
  const card = (group, key) => {
    const node = $(`#task-group-${group} #${key}`);
    assert.ok(node, `${key} is in ${group}`);
    return node;
  };
  const starts = (plan = 160) => card("not-started", `plan-${plan}`).querySelector(".plan-starts")?.textContent;
  const waiting = (waits, more = {}) => step(1600, 160, "edit", "waiting", {
    plan_issue: github("issues", 4602), paused: { waits: waits.map((wait) => ({ wait, text: `Waiting for ${wait}` })) }, ...more,
  });
  open();

  // One wait: a plan with its issue, its own before the one that keeps its record.
  const other = step(410, 41, "edit", "running", { plan_issue: github("issues", 4470) });
  const named = { ...other, shape: { named_issue: true }, issue: github("issues", 4476) };
  draw(named, waiting(["plan 41"]));
  assert.equal(starts(), "Starts after plan 41 (#4476).");
  // Nothing on it says it started: neither its title nor its steps.
  assert.match(card("not-started", "plan-160").querySelector(".task-title").textContent, /^Plan 160 · added T/);
  assert.match(card("not-started", "task-1600").textContent, /Not started yet/);
  assert.doesNotMatch(card("not-started", "plan-160").textContent, /Starting…|[Ss]tarted T/);
  assert.match(card("running", "plan-41").querySelector(".task-title").textContent, /^Plan 41 · started T/);

  // Several, joined; an issue and a pull request told apart by the work here, in the plan's own
  // repository alone, and one that nothing tells apart left as the plan names it.
  const ship = step(420, 42, "ship", "running", { pull_request: true, pull: github("pull", 4600), plan_issue: github("issues", 4481) });
  draw(named, ship, waiting(["plan 41", "#4600"]));
  assert.equal(starts(), "Starts after plan 41 (#4476) and pull request #4600.");
  draw(named, ship, waiting(["plan 41", "#4600", "#4481", "plan 40"]));
  assert.equal(starts(), "Starts after plan 41 (#4476), pull request #4600, issue #4481 and plan 40.");
  draw(ship, waiting(["acme/web#4600", "#4700"]));
  assert.equal(starts(), "Starts after acme/web#4600 and #4700.");

  // A live update of the plan it waits for changes the phrase on a card kept as drawn (#3184).
  const held = waiting(["plan 41"]);
  draw(other, held);
  assert.equal(starts(), "Starts after plan 41 (#4470).");
  draw(named, held);
  assert.equal(starts(), "Starts after plan 41 (#4476).");

  // Its start time, as its member's hourly limit gives it, and the other waits of a first step.
  const first = (status, progress) => step(1600, 160, "edit", status, { target: "w1:app", progress });
  for (const [status, progress, said] of [
    ["waiting", { phase: "queued", text: "waiting for w1's hourly limit (20 tasks): it frees one at 23:41" },
      "Starts at 23:41, when w1's hourly limit (20 tasks) frees one."],
    ["running", { phase: "queued", text: "waiting for a free slot on w1 (next in line)" }, "Waits for a free slot on w1."],
    ["running", { phase: "queued", text: "waiting for memory: 1 GB free" }, "Waits for memory on w1's machine."],
    ["waiting", { phase: "queued", waiting: "folder", text: "waiting for a free app folder on #devs (6 busy)" },
      "Waits for a free app folder on #devs."],
    ["waiting", { phase: "queued", waiting: "other", text: "waiting for its turn: 2nd in line for #devs" },
      "Waits for its turn, 2nd in line for #devs."],
    ["waiting", { phase: "peer_paused", waiting: "upgrade", text: "waits for w1 to upgrade to v0.40.0 (1 step still runs there)" },
      "Waits for w1 to upgrade to v0.40.0."],
    ["waiting", undefined, undefined],
  ]) {
    draw(first(status, progress));
    assert.equal(starts(), said);
    assert.doesNotMatch(card("not-started", "plan-160").textContent, /[Ss]tarted T/);
  }
  // Its first run ended before anything ran, cancelled while queued or failed as its peer never
  // came back from an upgrade, and its resume waits: nothing on its outer card says it started,
  // and the resume says what it waits for. Once a run of the family worked, its title says so.
  const resume = (plan, status, more = {}) => step(plan * 10, plan, "edit", status, { run: `r${plan}`, resumes: "r160", ...more });
  const queue = resume(161, "waiting", { target: "w1:app", progress: { phase: "queued", text: "waiting for a free app folder on w1" } });
  const outer = () => $("#plan-160").querySelector(".task-title").textContent;
  sandbox.openPlans.set(160, true);
  for (const status of ["cancelled", "failed"]) {
    const sent = step(1600, 160, "edit", status, { run: "r160", card: { kind: "model", started_ms: 1 } });
    draw(sent, queue);
    const family = card("not-started", "plan-160");
    assert.match(outer(), /^Plan 160 · added T/);
    assert.doesNotMatch(family.textContent, /[Ss]tarted T/);
    assert.equal(family.querySelector("#plan-161 .plan-starts").textContent, "Waits for a free app folder on w1.");
    for (const tasks of [
      [{ ...sent, card: { ...sent.card, ran: true } }, queue],
      // Another run that resumed the first ran, though the newest doesn't resume that one.
      [sent, resume(162, "cancelled", { card: { ran: true } }), resume(163, "waiting")],
    ]) {
      draw(...tasks);
      card("waiting", "plan-160");
      assert.match(outer(), /^Plan 160 · started T/);
      assert.equal($("#plan-160 .plan-starts"), null);
    }
  }
  sandbox.openPlans.delete(160);
  // A single task queued on its peer was sent there, not started.
  draw(task(4, "running", { progress: { phase: "queued", text: "waiting for a free slot on w1" } }));
  assert.match(card("not-started", "task-4").textContent, /for a slot.*Sent T/);
  // One whose connection dropped, before it started or since, isn't said to run, now or as its
  // timer ticks (data-waiting).
  for (const [group, ran, said] of [["not-started", undefined, "Sent"], ["waiting", true, "Started"]]) {
    draw(task(4, "running", { progress: { phase: "reconnecting", text: "reconnecting to w1" }, card: { started_ms: 1, ran } }));
    const lost = card(group, "task-4");
    assert.match(lost.textContent, new RegExp(`${said} T\\d+ · 1s so far`));
    assert.doesNotMatch(lost.textContent, /running 1s/);
    assert.ok(lost.querySelector(".elapsed").hasAttribute("data-waiting"));
  }

  // Waiting: what for, and no word of its start.
  draw(step(150, 150, "edit", "done"), step(151, 150, "ship", "running", { progress: { waiting: "github" } }));
  assert.match(card("waiting", "task-151").textContent, /on GitHub/);
  assert.equal(card("waiting", "plan-150").querySelector(".plan-starts"), null);

  // Failed: when its automatic resume starts, or the later plan that superseded it.
  const due = NOW / 1000 + 600;
  Object.assign(sandbox.state, {
    autoResumes: [{ run: "r120", due_unix: due, try_number: 1, tries: 3, reason: "the peer went away" }],
    runSuperseded: [{ id: "r130", by: { run: "r170", plan: 170, pulls: [] }, issues: [] }],
  });
  draw(step(120, 120, "a", "failed", { run: "r120" }), step(130, 130, "a", "failed", { run: "r130" }), step(170, 170, "a", "done"));
  assert.match(card("failed", "plan-120").textContent,
    new RegExp(`Resumes automatically at T${due * 1000} \\(try 1 of 3\\): the peer went away`));
  assert.match(card("failed", "plan-130").textContent, /No longer needed: its work was done in plan 170/);
  Object.assign(sandbox.state, { autoResumes: [], runSuperseded: [] });

  // Cancelled with a wait and a pause still on it: it neither waits nor asks to be resumed.
  sandbox.openPlans.set(180, true);
  draw(step(180, 180, "a", "cancelled", {
    output: "Cancelled by you.", approval_wait: { kind: "answer", owner: true },
    paused: { waits: [{ wait: "plan 41", text: "Waiting for plan 41" }], step: { by: "you", at_ms: NOW } },
  }));
  assert.doesNotMatch(card("cancelled", "plan-180").textContent, /[Ww]ait|Starts|Paused|until you resume/);
  sandbox.openPlans.delete(180);

  draw();
  for (const [name, stub] of stubs) sandbox[name] = stub;
}

(async () => {
  helperCases();
  await groupCases();
  await eightGroupCases();
  wordCases();
  heldMergeCases();
  await overlapCases();
  await filterCases();
  await findCases();
  await revealCases();
  await scheduleRevealCases();
})().then(() => console.log("ok: task groups"), (err) => {
  console.error(err);
  process.exitCode = 1;
});
