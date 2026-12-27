// Cases for Tasks grouped by status, with its filters and sorts and the find bar on top
// (ui/task-groups.js, #2498), run by tests/ui.rs: the pure helpers, then the Tasks pane as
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
  step(40, 40, "a", "waiting", { paused: { merge: true }, plan_run: { priority: "urgent" } }),
  step(50, 50, "a", "waiting", { paused: { waits: [{ blocked: true }] }, plan_run: { priority: "low" } }),
  step(60, 60, "a", "waiting", { progress: { waiting: "plans" } }),
];
const NEEDS = ["plan:50", "plan:40", "task:9", "task:7", "task:6", "task:2"];
const RUNNING = ["plan:10", "task:3"];
const WAITING = ["plan:60", "task:4"];
const ENDED = ["plan:30", "task:8", "task:5"];
const EARLIER = ["task:1"];

// ---------- the helpers ----------
function helperCases() {
  const s = (status, more = {}) => ({ status, ...more });
  const cases = [
    [[s("failed")], "needs"],
    [[s("done"), s("failed")], "needs"],
    [[s("running", { paused: { step: true } })], "needs"],
    [[s("waiting", { paused: { plan: true } })], "needs"],
    [[s("waiting", { paused: { merge: true } })], "needs"],
    [[s("waiting", { progress: { phase: "peer_paused" } })], "needs"],
    // One waiting for the offline peer that holds its branch goes on once that is back (#4013).
    [[s("waiting", { progress: { phase: "peer_paused", waiting: "holder" } })], "waiting"],
    [[s("waiting", { progress: { phase: "peer_paused", waiting: "upgrade" } })], "waiting"], // #4163
    [[s("waiting", { approval_wait: { kind: "answer", owner: true } })], "needs"],
    [[s("waiting", { paused: { waits: [{ blocked: true }] } })], "needs"],
    [[s("waiting", { paused: { waits: [{ files: ["src/a.rs"] }] } })], "waiting"],
    [[s("running")], "running"],
    [[s("done"), s("running"), s("waiting")], "running"],
    [[s("running", { progress: { phase: "queued" } })], "waiting"],
    [[s("running", { progress: { waiting: "github" } })], "waiting"],
    [[s("waiting", { approval_wait: { kind: "answer", owner: false } })], "waiting"],
    [[s("waiting", { paused: { waits: [{ files: [] }] } })], "waiting"],
    [[s("done")], "ended"],
    [[s("cancelled"), s("skipped")], "ended"],
    [[s("done", { paused: { step: true } })], "ended"],
    // A failed step of a run still going that is tried again with no one asking leaves Needs
    // you; one whose resume is only offered stays (#2961).
    [[s("failed", { retry: { kind: "automatic" } }), s("running")], "running"],
    [[s("failed", { retry: { kind: "queued" } }), s("waiting")], "waiting"],
    [[s("failed", { retry: { kind: "offer" } }), s("running")], "needs"],
    [[s("failed", { retry: { kind: "automatic" } }), s("failed"), s("running")], "needs"],
  ];
  for (const [steps, group] of cases) assert.equal(G.taskGroupOf(steps), group, JSON.stringify(steps));

  const items = G.taskGroupItems(TASKS(), [], NOW);
  const split = G.taskGroupSplit(items);
  assert.deepEqual(plain(Object.fromEntries(Object.entries(split).map(([k, v]) => [k, v.map((i) => i.key)]))),
    { needs: NEEDS, running: RUNNING, waiting: WAITING, ended: ENDED, earlier: EARLIER });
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
  const at = (finished) => G.taskGroupItems([task(1, "done", { finished_ms: finished })], [], NOW)[0].earlier;
  assert.equal(at(midnight - 1), true);
  assert.equal(at(midnight + MINUTE), false);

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
  storage.map.set(key, JSON.stringify({ running: "yes", gone: true, needs: true }));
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
/** The cards group `id` shows (not those the find hides, nor its inner group's). */
const cards = (id) => $(`#task-group-${id}`).children
  .filter((c) => !c.hasAttribute("data-find-group") && !classes(c).includes("empty") && !classes(c).includes("pane-find-miss"))
  .map(keyOf);
const groups = () => list().children.map((g) => g.getAttribute("data-group"));
/** Every card shown, group by group. */
const shown = () => ["needs", "running", "waiting", "ended", "ended-earlier"]
  .flatMap((id) => ($(`#task-group-${id}`) ? cards(id) : []));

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
  assert.deepEqual(groups(), ["needs", "running", "waiting", "ended"], "the groups, in order");
  assert.deepEqual([cards("needs"), cards("running"), cards("waiting"), cards("ended"), cards("ended-earlier")],
    [NEEDS, RUNNING, WAITING, ENDED, []], "each status in its group, newest first; a collapsed one draws none (#3184)");
  assert.ok($('#task-group-running [data-plan="10"] .plan-children [data-plan="20"]'), "a family stays one card");
  assert.equal($('[data-group="ended-earlier"]').parentNode, $("#task-group-ended"), "Ended before today is inside Ended");
  assert.deepEqual(["needs", "running", "waiting", "ended", "ended-earlier"].map(countOf), ["6", "2", "2", "4", "1"]);
  assert.match($('[data-task="8"]').textContent, /asked by a lead session/);
  // An ended plan's steps are drawn as its Steps list opens (#3184).
  for (const steps of list().querySelectorAll("details.plan-steps")) steps.drawSteps?.();
  assert.match($('[data-plan="10"]').textContent, /started by a schedule/);
  assert.match($('[data-plan="30"]').textContent, /started by the Inbox/);

  // Each group: a heading with a button that says whether it is open and what it opens.
  for (const id of ["needs", "running", "waiting", "ended"]) {
    const b = toggle(id);
    assert.equal(b.localName, "button");
    assert.equal(b.getAttribute("type"), "button");
    assert.equal(b.parentNode.localName, "h3");
    assert.equal(b.getAttribute("aria-expanded"), "true");
    assert.equal(b.getAttribute("aria-controls"), `task-group-${id}`);
    assert.ok(!$(`#task-group-${id}`).hidden);
  }
  assert.equal(toggle("needs").textContent, "Needs you 6");
  assert.equal(toggle("ended-earlier").parentNode.localName, "h4");
  assert.equal(toggle("ended-earlier").getAttribute("aria-expanded"), "false", "Ended before today starts collapsed");
  assert.ok($("#task-group-ended-earlier").hidden);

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

  // Live updates move a card to its new group; a family follows its newest run.
  open();
  const later = (changes) => TASKS().map((t) => (changes[t.id] ? { ...t, ...changes[t.id] } : t));
  sandbox.state.tasks = later({ 20: { status: "failed", finished_ms: NOW }, 3: { status: "done", finished_ms: NOW } });
  sandbox.renderTasks();
  assert.deepEqual(cards("needs"), ["plan:50", "plan:40", "plan:10", "task:9", "task:7", "task:6", "task:2"]);
  assert.deepEqual(groups(), ["needs", "waiting", "ended"], "an empty group isn't shown");
  assert.deepEqual(cards("ended"), ["plan:30", "task:8", "task:5", "task:3"]);
  sandbox.state.tasks = later({ 20: { status: "done", finished_ms: NOW } });
  sandbox.renderTasks();
  assert.deepEqual(cards("ended"), ["plan:30", "plan:10", "task:8", "task:5"], "the resumed plan ended: so did its family");

  // Nothing at all: no groups and no toolbar.
  sandbox.state.tasks = [];
  sandbox.renderTasks();
  assert.ok($("#task-filter-host").hidden);
  assert.deepEqual(list().children.map((c) => classes(c)[0]), ["empty"]);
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
  const moving = line("waiting");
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
    assert.equal($("#task-group-waiting #plan-4117"), null);
  }
  draw(work);
  assert.ok(line("waiting").textContent.includes(work.status));
}

async function filterCases() {
  // Each filter, from a shared link: the cards it shows, group by group.
  const filters = [
    ["is=needs", NEEDS],
    ["is=running&is=waiting", [...RUNNING, ...WAITING]],
    ["is=ended", [...ENDED, ...EARLIER]],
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
  assert.deepEqual(["needs", "running", "waiting", "ended"].map(countOf), ["1 of 6", "1 of 2", "0 of 2", "0 of 4"]);
  assert.equal($("#task-group-waiting").children[0].textContent, "None shown: the filters or the find hide them.");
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
    ["newest", NEEDS, ENDED],
    ["oldest", ["task:2", "task:6", "task:7", "task:9", "plan:40", "plan:50"], ["task:5", "task:8", "plan:30"]],
    ["active", ["task:9", "task:2", "plan:50", "plan:40", "task:7", "task:6"], ["plan:30", "task:8", "task:5"]],
    ["priority", ["plan:40", "task:9", "task:7", "task:6", "task:2", "plan:50"], ["task:8", "task:5", "plan:30"]],
    ["progress", NEEDS, ["plan:30", "task:5", "task:8"]],
    ["plan", ["plan:40", "plan:50", "task:9", "task:7", "task:6", "task:2"], ["plan:30", "task:8", "task:5"]],
  ];
  assert.deepEqual(document.querySelectorAll("#tasks-filter-sort option").map((o) => o.textContent),
    ["Newest started", "Oldest started", "Recently active", "Priority", "Most progress", "Plan number"]);
  for (const [sort, needs, ended] of sorts) {
    open(`#tasks?sort=${sort}`);
    assert.deepEqual([cards("needs"), cards("ended")], [needs, ended], sort);
  }
}

async function findCases() {
  // The find applies on top of the filters: the counts and what is shown say so.
  const { find } = open();
  find.set("plan:30");
  assert.deepEqual(shown(), ["plan:30"]);
  assert.deepEqual(["needs", "running", "waiting", "ended"].map(countOf), ["0 of 6", "0 of 2", "0 of 2", "1 of 4"]);
  const placeholder = (id) => $(`#task-group-${id}`).children.find((c) => classes(c).includes("empty"))?.textContent;
  assert.equal(placeholder("needs"), "None shown: the filters or the find hide them.", "a group the find empties says why");
  assert.equal(placeholder("ended"), undefined, "a group with a card shown has no placeholder");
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
  assert.equal(countOf("ended"), "0 of 3", "the hidden ones stay, still hidden by the find");
  assert.ok($('#task-group-ended [data-task="8"]') && $('#task-group-ended [data-task="5"]'));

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
  // Where a card is: its group (Ended before today inside Ended), and whether it is hidden.
  const items = G.taskGroupItems(TASKS(), [], NOW);
  const place = (key, shown = null) => {
    const p = G.taskGroupPlace(items, shown, key);
    return p && { key: p.item.key, hidden: p.hidden, groups: plain(p.groups) };
  };
  assert.deepEqual(place("task:1"), { key: "task:1", hidden: false, groups: ["ended", "ended-earlier"] });
  assert.deepEqual(place("task:11"), { key: "plan:10", hidden: false, groups: ["running"] }, "a step: its plan's card");
  assert.deepEqual(place("plan:20"), { key: "plan:10", hidden: false, groups: ["running"] }, "a run: its family's card");
  assert.deepEqual(place("task:3", new Set(["task:9"])), { key: "task:3", hidden: true, groups: ["running"] });
  assert.equal(place("plan:99"), null);

  // A link to a card in a collapsed group (Show its task in the Plans view, Ask again): the
  // groups holding it expand, and stay so, and it has the focus.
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

(async () => {
  helperCases();
  await groupCases();
  await overlapCases();
  await filterCases();
  await findCases();
  await revealCases();
  await scheduleRevealCases();
})().then(() => console.log("ok: task groups"), (err) => {
  console.error(err);
  process.exitCode = 1;
});
