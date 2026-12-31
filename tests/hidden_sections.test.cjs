// The page's sections drawn only while they show, and its timers and counts changed in place
// (issue #2332), run by tests/ui.rs: app.js's own renderTasks, renderPeers, renderSquads and
// renderProjects, its live updates (applyEvent) and its timers (tickTimers), on ui/index.html's
// own Tasks pane, peers pane and Settings page, on the small fake page of tests/fake-page.cjs.
// The browser's part is played here: what shows (checkVisibility: nothing hidden, nor in a
// collapsed pane, as ui/app.css hides them) and a ResizeObserver, which tells the sections it
// watches that they got a box as the page is laid out again (layOut).
// - `tasks`: Tasks, its pane collapsed, isn't drawn as tasks change, while the pane's counts
//   change in place; it is drawn once, with the latest, as the pane opens again; Show in Tasks
//   draws it at once;
// - `peers`: the connected peers, their pane collapsed, and Settings' allowlist, squads,
//   projects, digital workers and held pull requests, Settings closed, aren't drawn as the
//   peers and tasks change, while the counts change in place; each is drawn with the latest as
//   it shows again;
// - `timers`: each second the page's timer changes how long each task has run and how long its
//   progress line has gone on in place: the card and its list stay, only their words change.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, mount, mountSettings } = require("./fake-page.cjs");
const { app, loadApp, slice, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const NOW = new Date(2026, 11, 13, 12, 0).getTime();
const MIN = 60_000;

// ---------- the browser ----------
/// Whether an element shows, as ui/app.css lays the page out: not while it or what holds it is
/// hidden ([hidden] is display: none), nor inside a collapsed pane but for its head.
Element.prototype.checkVisibility = function checkVisibility() {
  for (let n = this; n instanceof Element; n = n.parentNode) {
    if (n.hasAttribute("hidden")) return false;
    const pane = n.parentNode;
    if (pane instanceof Element && pane.hasAttribute("data-collapsed") && pane.matches(".pane") && !n.matches(".pane-head")) return false;
  }
  return this.isConnected;
};
/// The elements watched for their size, each with its observer.
const watched = new Map();
class ResizeObserver {
  constructor(callback) {
    this.callback = callback;
  }
  observe(node) {
    watched.set(node, this);
  }
  unobserve(node) {
    watched.delete(node);
  }
  disconnect() {}
}
/// The page laid out again: each watched element that shows now got a box, and its observer is told.
function layOut() {
  for (const [node, observer] of [...watched]) if (node.checkVisibility()) observer.callback([{ target: node }], observer);
}

// ---------- the page ----------
const noop = () => {};
const toasts = [];
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, URLSearchParams, ResizeObserver, console, setTimeout, clearTimeout,
  CSS: { escape: (s) => s },
  state: {
    me: { name: "boss" }, tasks: [], runs: [], peers: [], trusted: [], squads: [], projects: [], runLinks: [], peerNames: {},
  },
  authLost: false, token: "token",
  toast: (message) => toasts.push(message),
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(), waitRequests: new Map(),
  stamp: (ms) => `T${ms}`, providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  resumeOffer: () => ({}), resumeCardLine: () => null, icon: () => null, ICONS: {},
  resumeAnd: (words) => words.join(" and "), autoResumeEnabled: true,
  avatar: () => null, machineLine: () => null, renderMeAvatar: noop,
  redrawChats: noop, hideResolvedRefusals: noop, renderTaskOptions: noop, syncEditorModels: noop, syncAskTurn: noop,
});
// ui/index.html's panes and Settings page, Settings closed as the page opens; then the scripts
// that draw in them, as the page loads them (ui/workers.js wires its buttons as it loads).
mount(index, "aside", 'class="sidebar pane" id="peers-pane"');
mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
mountSettings(index);
mount(index, "dialog", 'id="worker-dialog"');
mount(index, "dialog", 'id="worker-view-dialog"');
assert.ok($("#settings").hidden, "Settings is closed as the page opens");
for (const file of ["models.js", "menu.js", "plan-family.js", "task-clear.js", "pane-filter.js", "pane-find.js", "task-groups.js", "layout.js", "workers.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
// The peers' cards and the Merging card keep what their buttons are doing (app.js's statements),
// and the page's clock is at NOW.
for (const code of [
  slice("const peerUpgradePending =", "function resolvedRefusal("), statement("let savingMergeFreeze"),
  statement("const mergeReleases"), statement("let mergeHoldsError"),
]) {
  vm.runInContext(`"use strict";\n${code}`, sandbox, { filename: "app.js" });
}
vm.runInContext(`Date.now = () => ${NOW};`, sandbox);
const fakeStorage = () => {
  const map = new Map();
  return { getItem: (k) => map.get(k) ?? null, setItem: (k, v) => map.set(k, String(v)), removeItem: (k) => map.delete(k) };
};
const fakeWindow = () => ({
  location: { hash: "", pathname: "/", search: "" }, history: { replaceState() {} }, addEventListener() {},
  setTimeout: () => 0, clearTimeout() {},
});
vm.runInContext("taskGroupsInit", sandbox)({ win: fakeWindow(), storage: fakeStorage(), profile: "work", now: () => NOW });
// The allowlist's toolbar, made as the list is first drawn, reads the page's own window.
sandbox.window = { ...fakeWindow(), localStorage: fakeStorage() };

const task = (id, status, more = {}) => ({
  id, status, provider: "copilot", target: "local", prompt: `task ${id}`, started_ms: NOW - 10 * MIN + id * MIN, ...more,
});
/// The cards Tasks shows, by task id.
const cards = () => $("#task-list").querySelectorAll("[data-task]").map((c) => Number(c.getAttribute("data-task")));
/// Every element `node` holds: the same objects while nothing in it is drawn again.
const inside = (node) => node.querySelectorAll("*");
const same = (a, b) => a.length === b.length && a.every((n, i) => n === b[i]);
/// The pane `id` collapsed to its rail, or open again (as ui/layout.js's applyLayout marks it).
const collapse = (id, collapsed) => (collapsed ? $(`#${id}`).setAttribute("data-collapsed", "") : $(`#${id}`).removeAttribute("data-collapsed"));
/// The agent sends a task as it changes, as it does live, and the next frame draws (#3184).
const sends = (t) => {
  sandbox.applyEvent({ type: "task", task: t });
  sandbox.flushRedraws();
};
/// The agent sends its peers, as it does live, and the next frame draws (#3184).
const peersSent = (msg) => {
  sandbox.applyEvent(msg);
  sandbox.flushRedraws();
};

function tasksCases() {
  sandbox.state.tasks = [task(1, "running")];
  sandbox.renderTasks();
  assert.deepEqual(cards(), [1]);

  // Its pane collapsed, Tasks isn't drawn as tasks come and change: its cards stay as they
  // were, while the counts on the pane's rail and Tasks' heading change in place.
  collapse("tasks-pane", true);
  const drawn = inside($("#task-list"));
  sends(task(2, "running"));
  sends(task(3, "waiting"));
  sends(task(1, "done", { finished_ms: NOW }));
  assert.deepEqual(cards(), [1], "not drawn while its pane is collapsed");
  assert.ok(same(inside($("#task-list")), drawn), "its cards untouched");
  assert.deepEqual([$("#task-count").textContent, $("#tasks-pane-counts").textContent], ["3", "1 running"]);
  assert.ok(watched.has($("#task-list")), "it waits to show");

  // As the pane opens again, it is drawn once, with the latest.
  collapse("tasks-pane", false);
  layOut();
  assert.deepEqual(cards().sort(), [1, 2, 3]);
  assert.equal($("#task-list").querySelector('[data-task="1"]').closest(".task-group").getAttribute("data-group"), "done");
  assert.ok(!watched.has($("#task-list")), "drawn, it no longer waits");
  const shown = inside($("#task-list"));
  layOut();
  assert.ok(same(inside($("#task-list")), shown), "drawn once");

  // While it shows, each change draws it at once.
  sends(task(4, "running"));
  assert.ok(cards().includes(4));

  // Show in Tasks draws a list that waits at once, so the card it goes to is the latest.
  collapse("tasks-pane", true);
  sends(task(5, "running"));
  assert.ok(!cards().includes(5));
  sandbox.showStep(5);
  assert.ok(cards().includes(5), "drawn for Show in Tasks");
  assert.equal(document.activeElement, $('[data-task="5"]'));
  assert.ok(!watched.has($("#task-list")));
  collapse("tasks-pane", false);
}

function peersCases() {
  const peer = (n, running) => ({
    id: `p${n}`, short: `p${n}`, name: `w${n}`, version: "1.0.0", capabilities: ["copilot"], load: { running, queued: 0, slots: 2 },
  });
  const trusted = (n, connected) => ({ id: `p${n}`, short: `p${n}`, name: `w${n}`, connected, shares: [], access: "read" });
  const peersOf = (list, extra = {}) => ({
    type: "peers", peers: list, trusted: [trusted(1, true), trusted(2, list.length > 1), trusted(3, false)], ignored: [],
    squads: [{ name: "any", built_in: true, members: [1, 2, 3].map((n) => ({ name: `w${n}`, online: n <= list.length })) }],
    projects: [], peer_names: {}, ...extra,
  });
  peersSent(peersOf([peer(1, 0)]));
  assert.equal($("#peer-list").querySelectorAll("li.peer").length, 1);
  // A peer's load badge on its card says its counts in place as tasks change: the same badge,
  // its words and title moved on.
  const badge = $("#peer-load-p1");
  const idle = [badge.textContent, badge.getAttribute("class")];
  sandbox.state.peers[0].load = { running: 2, queued: 0, slots: 2 };
  sandbox.renderTasks();
  assert.equal($("#peer-load-p1"), badge, "the same badge");
  assert.notDeepEqual([badge.textContent, badge.getAttribute("class")], idle);
  assert.equal(badge.textContent, sandbox.loadBadge(sandbox.state.peers[0]).textContent);
  // A digital worker, and a pull request whose merge is held: Settings lists them.
  Object.assign(vm.runInContext("workerState", sandbox), {
    loaded: true, canOwn: true, profile: "boss", list: [{ name: "helper", providers: [], folders: [], process: { state: "off" } }],
  });
  sandbox.renderWorkers();
  sandbox.state.tasks = [task(9, "waiting", { plan: 9, step: "ship", pull_request: true, paused: { merge: { by: "boss", at_ms: NOW } } })];
  sandbox.renderTasks();
  // Settings is closed: its allowlist, squads, projects, workers and held pull requests wait to show.
  const lists = ["#trust-list", "#squad-list", "#project-list", "#worker-list", "#plan-merge-holds"];
  assert.deepEqual(lists.map((id) => $(id).children.length), [0, 0, 0, 0, 0]);

  // The peers pane collapsed, its list isn't drawn as the peers change: the counts on its head
  // and rail change in place.
  collapse("peers-pane", true);
  const drawn = inside($("#peer-list"));
  peersSent(peersOf([peer(1, 1), peer(2, 0)]));
  peersSent(peersOf([peer(1, 2), peer(2, 1)]));
  assert.ok(same(inside($("#peer-list")), drawn), "not drawn while its pane is collapsed");
  assert.deepEqual([$("#peer-count").textContent, $("#peer-count").getAttribute("aria-label"), $("#peers-pane-counts").textContent],
    ["2", "2 connected", "2 online"]);
  collapse("peers-pane", false);
  layOut();
  assert.deepEqual($("#peer-list").querySelectorAll("li.peer").map((li) => li.querySelector(".name").textContent), ["w1", "w2"]);

  // Settings opened, its lists are drawn with the latest: the allowlist, the squads (#any with
  // two online), the projects, the worker and the held pull request.
  $("#settings").hidden = false;
  layOut();
  const online = () => $("#squad-list").querySelector(".squad .sub").textContent;
  assert.deepEqual($("#trust-list").querySelectorAll("li.peer").map((li) => li.querySelector(".name").textContent), ["w1", "w2", "w3"]);
  assert.equal(online(), "every peer on your allowlist · 3 peers · 2 online");
  assert.equal($("#project-list").querySelectorAll("li.empty").length, 1);
  assert.deepEqual($("#worker-list").querySelectorAll("li.worker").map((li) => li.getAttribute("data-worker")), ["helper"]);
  assert.deepEqual($("#plan-merge-holds").querySelectorAll("li.merge-hold").map((li) => li.querySelector("p").textContent),
    ["Step ship's pull request · plan 9, step ship"]);
  // Closed again, they wait again; opened, they show the latest.
  $("#settings").hidden = true;
  peersSent(peersOf([peer(1, 2)]));
  assert.equal(online(), "every peer on your allowlist · 3 peers · 2 online", "not drawn while Settings is closed");
  $("#settings").hidden = false;
  layOut();
  assert.equal(online(), "every peer on your allowlist · 3 peers · 1 online");
  $("#settings").hidden = true;
}

function timersCases() {
  // The page's timer runs each second (init): tickTimers.
  assert.ok(app.includes("elapsedTicker = setInterval(() => tickTimers(), 1000);"));
  const usual = { check: "claims", peer: "w1", millis: 5 * MIN };
  sandbox.state.tasks = [task(1, "running", {
    started_ms: NOW - 3 * MIN, target: "w1",
    progress: { phase: "checking", text: "running check claims", since_ms: NOW - 2 * MIN, usual },
  })];
  sandbox.renderTasks();
  const card = $('[data-task="1"]');
  const [ran, line] = [card.querySelector(".elapsed"), card.querySelector(".progress-time")];
  assert.deepEqual([ran.textContent, line.textContent], ["running 3m 0s", " for 2 min · usually 5 min on w1"]);
  const drawn = inside($("#task-list"));
  // A minute on: how long it has run and how long its check has gone on change in place, the
  // card and the list as they were.
  sandbox.tickTimers(NOW + MIN);
  assert.deepEqual([ran.textContent, line.textContent], ["running 4m 0s", " for 3 min · usually 5 min on w1"]);
  assert.ok(same(inside($("#task-list")), drawn), "the card and its list stay as they were");
  // A tick that changes nothing changes nothing.
  sandbox.tickTimers(NOW + MIN);
  assert.ok(same(inside($("#task-list")), drawn));
  // Past twice its usual time and 10 minutes over, its line turns into the warning: that line,
  // only, is drawn again.
  sandbox.tickTimers(NOW + 14 * MIN);
  const warned = card.querySelector(".progress-time");
  assert.notEqual(warned, line);
  assert.equal(warned.querySelector(".long-run").textContent, "longer than usual: 16 min, usually 5 min on w1");
  assert.equal($('[data-task="1"]'), card, "the card stays");
  const long = warned.querySelector(".long-run");
  sandbox.tickTimers(NOW + 15 * MIN);
  assert.equal(card.querySelector(".long-run"), long, "and then changes in place");
  assert.equal(long.textContent, "longer than usual: 17 min, usually 5 min on w1");
}

const sections = { tasks: tasksCases, peers: peersCases, timers: timersCases };
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
