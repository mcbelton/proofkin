// The page's live redraws coalesced to a frame, put off while what they draw doesn't show, and
// the shared list helpers (ui/app/14-redraws.js and ui/app/10-core.js, #3184), run by tests/ui.rs
// one section at a time: app.js's own applyEvent, renderTasks, renderPeers and renderNeedsYou on
// ui/index.html's Tasks pane, peers pane and Settings page, on the small fake page of
// tests/fake-page.cjs. The browser's part is played here: frames (requestAnimationFrame) on a
// virtual clock that only the test moves, so nothing hangs on the time of day; what shows
// (checkVisibility); a ResizeObserver (layOut); and the page going to the background and back.
// - `coalesce`: 50 events in 100 ms (tasks, peers and the Inbox's counts) draw Tasks, the peers
//   and Needs you once each, at one frame, with the latest; a lone event draws at the next frame;
// - `collapsed`: the tasks pane collapsed, task events and the Inbox's counts draw nothing in
//   Tasks' list nor in the Needs you strip, while the pane's counts change in place; the pane
//   opened, each is drawn once, with the latest;
// - `background`: while the page is in the background events draw nothing and ask for no
//   frame; shown again, each pane is drawn once;
// - `details`: a section in a closed <details> waits until it opens;
// - `reconcile`: a keyed list keeps its rows' elements, moves only what moved, keeps the focus
//   and the scroll, and drops rows gone;
// - `window`: a long list shows a page of rows at a time, each saying where it is in the whole
//   list; Show more draws the next page, keeps the focus while more are left, then moves it to
//   the first row it drew; a status says how many show once Show more draws, and is cleared,
//   not read out, as a live update changes the count; a focused row stays drawn;
// - `chunks`: a big draw runs in chunks within its budget, a frame apart, and stops once
//   cancelled;
// - `peer-rows`: a change to one connected peer draws its card alone, the others and the focus
//   untouched, as do a peer coming and another going; on a new day every card is drawn again;
// - `needs-you-rows`: the folded Needs you items are drawn once the fold opens, a page at a time
//   with Show more; a change to one item draws its row alone, in the first rows or the fold,
//   and the focus stays, on its new button if its own row changed;
// - `standin-rows`: a change to one stand-in message draws its row in Messages alone, the others
//   and the focus untouched, as does a newer message coming first;
// - `task-cards`: a Tasks card a live update keeps is drawn again as the clock it shows moves
//   on: each minute while a peer reviews its pull request, and every card on a new day; and a
//   plan's as the merge order of any project of its family changes;
// - `tasks-place`: whatever an update brings, a reader in the middle of 60 plans keeps the card in
//   view at its height, the focus, and the elements of every card that says the same (#5173).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, $, fire, mount, mountSettings } = require("./fake-page.cjs");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const NOW = new Date(2026, 11, 13, 12, 0).getTime();
const MIN = 60_000;

// ---------- the browser ----------
/// Whether an element shows, as ui/app.css lays the page out: not while it or what holds it is
/// hidden, nor inside a collapsed pane but for its head.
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
/// The page in the background or shown again, as the browser says it (visibilitychange).
const pageListeners = {};
document.addEventListener = (type, fn) => (pageListeners[type] ??= []).push(fn);
document.removeEventListener = (type, fn) => {
  pageListeners[type] = (pageListeners[type] ?? []).filter((f) => f !== fn);
};
function background(hidden) {
  document.hidden = hidden;
  document.visibilityState = hidden ? "hidden" : "visible";
  for (const fn of pageListeners.visibilitychange ?? []) fn({ type: "visibilitychange" });
}
/// Frames on a virtual clock: `time` (ms) moves only by advance(), which runs a frame every 16 ms.
const frames = { time: 0, next: 16, queue: new Map(), id: 0, ran: 0 };
function requestAnimationFrame(fn) {
  frames.id += 1;
  frames.queue.set(frames.id, fn);
  return frames.id;
}
function cancelAnimationFrame(id) {
  frames.queue.delete(id);
}
/// Moves the clock to `to` ms, running each frame due on the way, and `at(ms)` first at each ms.
function advance(to, at = () => {}) {
  for (let ms = frames.time; ms <= to; ms += 1) {
    frames.time = ms;
    at(ms);
    if (ms === frames.next) {
      frames.next += 16;
      const due = [...frames.queue];
      frames.queue.clear();
      for (const [, fn] of due) fn(ms);
      frames.ran += 1;
    }
  }
  frames.time = to + 1;
}

// ---------- the page ----------
const noop = () => {};
const sandbox = Object.assign(loadApp({}), {
  document, Node, HTMLElement: Element, URLSearchParams, ResizeObserver, console,
  requestAnimationFrame, cancelAnimationFrame,
  // The scheduler's own frames are requestAnimationFrame's; no other timer runs here.
  setTimeout: () => assert.fail("a frame is asked for by requestAnimationFrame"), clearTimeout: noop,
  CSS: { escape: (s) => s },
  state: {
    me: { name: "boss" }, tasks: [], runs: [], peers: [], trusted: [], squads: [], projects: [], runLinks: [], peerNames: {},
    approvals: [], ignored: [],
  },
  authLost: false, token: "token",
  toast: (message) => assert.fail(`no toast: ${message}`),
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(), waitRequests: new Map(),
  stamp: (ms) => `T${ms}`, providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  resumeOffer: () => ({}), resumeCardLine: () => null, icon: () => null, ICONS: {},
  resumeAnd: (words) => words.join(" and "), autoResumeEnabled: true,
  avatar: () => null, machineLine: () => null, renderMeAvatar: noop,
  redrawChats: noop, hideResolvedRefusals: noop, renderTaskOptions: noop, syncEditorModels: noop, syncAskTurn: noop,
  // The Inbox's collection is kept by its own page (ui/inbox.js), not on this one.
  onCollectionEvent: noop,
});
mount(index, "aside", 'class="sidebar pane" id="peers-pane"');
mount(index, "section", 'class="tasks-panel pane" id="tasks-pane"');
mountSettings(index);
mount(index, "dialog", 'id="worker-dialog"');
mount(index, "dialog", 'id="worker-view-dialog"');
const status = document.createElement("p");
status.setAttribute("id", "needs-you-status");
body.append(status);
for (const file of ["models.js", "menu.js", "plan-family.js", "task-clear.js", "pane-filter.js", "pane-find.js", "task-groups.js", "layout.js", "workers.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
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
// Pages big enough to draw every card: these cases count draws, not pages (#3184).
vm.runInContext("taskGroupsInit", sandbox)({ win: fakeWindow(), storage: fakeStorage(), profile: "work", now: () => NOW, page: 1000 });

/// How often each pane was drawn: the page's own draws, counted as the scheduler and the other
/// draws call them.
const draws = { tasks: 0, peers: 0, needsYou: 0 };
for (const [name, key] of [["renderTasks", "tasks"], ["renderPeers", "peers"], ["renderNeedsYou", "needsYou"]]) {
  const draw = sandbox[name];
  sandbox[name] = (...args) => {
    draws[key] += 1;
    return draw(...args);
  };
}
const drawn = () => ({ ...draws });
const counted = (before) => Object.fromEntries(Object.entries(draws).map(([k, n]) => [k, n - before[k]]));

const task = (id, status, more = {}) => ({
  id, status, provider: "copilot", target: "local", prompt: `task ${id}`, started_ms: NOW - 10 * MIN + id * MIN, ...more,
});
const peer = (n, running) => ({
  id: `p${n}`, short: `p${n}`, name: `w${n}`, version: "1.0.0", capabilities: ["copilot"], load: { running, queued: 0, slots: 2 },
});
const peersOf = (list) => ({
  type: "peers", peers: list, trusted: list.map((p) => ({ id: p.id, short: p.short, name: p.name, connected: true, shares: [], access: "read" })),
  ignored: [], squads: [], projects: [], peer_names: {},
});
let inboxVersion = 0;
const inboxCounts = (n) => ({ type: "collection", collection: "inbox", version: ++inboxVersion, inbox_counts: { needs_you: n } });
const send = (msg) => sandbox.applyEvent(msg);
/// The cards Tasks shows, by task id.
const cards = () => $("#task-list").querySelectorAll("[data-task]").map((c) => Number(c.getAttribute("data-task")));
/// Every element `node` holds: the same objects while nothing in it is drawn again.
const inside = (node) => [node, ...node.querySelectorAll("*")];
const same = (a, b) => a.length === b.length && a.every((n, i) => n === b[i]);
const collapse = (id, collapsed) => (collapsed ? $(`#${id}`).setAttribute("data-collapsed", "") : $(`#${id}`).removeAttribute("data-collapsed"));
/// The page as it opens: a task, a peer and an Inbox request that waits, drawn.
function opened() {
  sandbox.state.tasks = [task(1, "running")];
  sandbox.state.peers = [peer(1, 0)];
  sandbox.state.inboxCounts = { needs_you: 1 };
  sandbox.renderPeers();
  sandbox.renderTasks();
  sandbox.flushRedraws();
  assert.deepEqual(cards(), [1]);
}

function coalesceCases() {
  opened();
  const before = drawn();
  // 50 events, one every 2 ms over 98 ms: tasks coming and changing, the peers' loads, and the
  // Inbox's count of what waits for the owner.
  let sent = 0;
  const at = (ms) => {
    if (ms % 2 || ms >= 100) return;
    sent += 1;
    if (sent % 5 === 0) send(peersOf([peer(1, sent % 3), peer(2, 0)]));
    else if (sent % 5 === 1) send(inboxCounts(sent));
    else send({ type: "task", task: task(sent, sent % 2 ? "running" : "waiting") });
  };
  const drawnAt = [];
  const draw = sandbox.renderTasks;
  sandbox.renderTasks = (...args) => {
    drawnAt.push(frames.time);
    return draw(...args);
  };
  try {
    advance(400, at);
  } finally {
    sandbox.renderTasks = draw;
  }
  assert.equal(sent, 50);
  assert.deepEqual(counted(before), { tasks: 1, peers: 1, needsYou: 1 }, "each pane affected is drawn once");
  assert.equal(drawnAt.length, 1);
  assert.ok(drawnAt[0] >= 98 && drawnAt[0] <= 160, `drawn at one frame once the burst ended: ${drawnAt[0]} ms`);
  // ...with the latest: every task sent, the peers' last list, and the Inbox's last count.
  const tasks = Array.from({ length: 50 }, (_, i) => i + 1).filter((n) => n === 1 || (n % 5 !== 0 && n % 5 !== 1));
  assert.deepEqual(cards().sort((a, b) => a - b), tasks);
  assert.deepEqual($("#peer-list").querySelectorAll("li.peer").map((li) => li.querySelector(".name").textContent), ["w1", "w2"]);
  assert.match($("#needs-you-list").textContent, /46 Inbox requests/);
  assert.equal(frames.queue.size, 0, "no frame is asked for once all is drawn");

  // A lone event draws at the next frame.
  const lone = drawn();
  const from = frames.time;
  advance(frames.time + 40, (ms) => ms === from && send({ type: "task", task: task(99, "running") }));
  assert.deepEqual(counted(lone), { tasks: 1, peers: 0, needsYou: 1 });
  assert.ok(cards().includes(99));
}

function collapsedCases() {
  opened();
  collapse("tasks-pane", true);
  const list = inside($("#task-list"));
  const strip = inside($("#needs-you"));
  const stripText = $("#needs-you").textContent;
  const before = drawn();
  let n = 1;
  let waiting = 1;
  const start = frames.time;
  advance(start + 300, (ms) => {
    if (ms % 10 || ms - start > 200) return;
    n += 1;
    send({ type: "task", task: task(n, "running") });
    if (ms % 50 === 0) {
      waiting = n;
      send(inboxCounts(n));
    }
  });
  assert.ok(same(inside($("#task-list")), list), "Tasks' list is untouched while its pane is collapsed");
  assert.ok(same(inside($("#needs-you")), strip), "and so is the Needs you strip");
  assert.equal($("#needs-you").textContent, stripText);
  assert.deepEqual(cards(), [1]);
  // The counts on the pane's head and Tasks' heading change in place.
  assert.equal($("#task-count").textContent, String(n));
  assert.equal($("#tasks-pane-needs-you").hidden, false);
  assert.ok(watched.has($("#task-list")) && watched.has($("#needs-you")), "each waits to show");
  assert.ok(counted(before).tasks <= Math.ceil(300 / 16), "no more than one draw a frame");

  // Opened, each is drawn once, with the latest.
  collapse("tasks-pane", false);
  const opening = drawn();
  layOut();
  assert.deepEqual(cards().sort((a, b) => a - b), Array.from({ length: n }, (_, i) => i + 1));
  assert.match($("#needs-you-list").textContent, new RegExp(`^${waiting} Inbox requests`));
  assert.ok(!watched.has($("#task-list")) && !watched.has($("#needs-you")), "drawn, they no longer wait");
  const shown = [inside($("#task-list")), inside($("#needs-you"))];
  layOut();
  assert.ok(same(inside($("#task-list")), shown[0]) && same(inside($("#needs-you")), shown[1]), "drawn once");
  assert.deepEqual(counted(opening), { tasks: 0, peers: 0, needsYou: 0 }, "the draws put off, not the whole pane again");
}

function backgroundCases() {
  opened();
  const list = inside($("#task-list"));
  background(true);
  const before = drawn();
  advance(frames.time + 200, (ms) => {
    if (ms % 10) return;
    send({ type: "task", task: task(2 + ms / 10, "running") });
    send(peersOf([peer(1, ms % 3)]));
  });
  assert.deepEqual(counted(before), { tasks: 0, peers: 0, needsYou: 0 }, "nothing is drawn in the background");
  assert.equal(frames.queue.size, 0, "nor is a frame asked for");
  assert.ok(same(inside($("#task-list")), list));
  // Shown again, each pane is drawn once, with the latest.
  background(false);
  assert.deepEqual(counted(before), { tasks: 1, peers: 1, needsYou: 1 });
  assert.equal(cards().length, 22);
  advance(frames.time + 100);
  assert.deepEqual(counted(before), { tasks: 1, peers: 1, needsYou: 1 }, "and not again at the next frames");

  // A section put off while the page was in the background is drawn as it shows again, though
  // nothing asks for it again.
  const section = document.createElement("ul");
  body.append(section);
  let drew = 0;
  background(true);
  assert.equal(sandbox.deferWhileHidden(section, () => { drew += 1; }), true);
  background(false);
  assert.equal(drew, 1);
  section.remove();
}

function detailsCases() {
  const details = document.createElement("details");
  const summary = document.createElement("summary");
  const section = document.createElement("ul");
  details.append(summary, section);
  body.append(details);
  let drew = 0;
  assert.equal(sandbox.deferWhileHidden(section, () => { drew += 1; }), true, "a closed <details> puts the draw off");
  assert.equal(sandbox.deferWhileHidden(section, () => { drew += 10; }), true);
  layOut();
  assert.equal(drew, 0, "still closed");
  details.setAttribute("open", "");
  layOut();
  assert.equal(drew, 10, "opened, only the last draw put off runs, once");
  layOut();
  assert.equal(drew, 10);
  assert.equal(sandbox.deferWhileHidden(section, () => { drew += 1; }), false, "open, it draws at once");
  details.remove();
}

/// A browser blurs an element it moves, and a list's scroll can jump: played here, so a helper
/// that keeps them must put them back.
function movesBlurAndScroll(list) {
  for (const name of ["after", "prepend"]) {
    const move = Element.prototype[name];
    Element.prototype[name] = function moved(...nodes) {
      if (nodes.some((n) => n instanceof Element && n.contains(document.activeElement))) document.activeElement = body;
      if (list.contains(this)) list.scrollTop = 0;
      return move.apply(this, nodes);
    };
  }
}

function reconcileCases() {
  const list = document.createElement("ul");
  body.append(list);
  movesBlurAndScroll(list);
  const row = (item) => sandbox.el("li", {}, sandbox.el("button", { type: "button", text: item.name }));
  const update = (node, item) => {
    const button = node.querySelector("button");
    if (button.textContent !== item.name) button.textContent = item.name;
  };
  const draw = (items) => sandbox.reconcileList(list, items, { key: (i) => i.id, create: row, update });
  const keys = () => list.children.map((li) => li.getAttribute("data-key"));
  const first = draw(["a", "b", "c", "d", "e"].map((id) => ({ id, name: id.toUpperCase() })));
  assert.deepEqual(keys(), ["a", "b", "c", "d", "e"]);
  const nodes = new Map(first.map((n) => [n.getAttribute("data-key"), n]));
  list.querySelector('[data-key="c"] button').focus();
  list.scrollTop = 40;

  // c moves to the top, b goes, f comes, d is renamed.
  const second = draw([{ id: "c", name: "C" }, { id: "a", name: "A" }, { id: "d", name: "D2" }, { id: "f", name: "F" }, { id: "e", name: "E" }]);
  assert.deepEqual(keys(), ["c", "a", "d", "f", "e"]);
  for (const k of ["a", "c", "d", "e"]) assert.equal(list.querySelector(`[data-key="${k}"]`), nodes.get(k), `row ${k} is the same element`);
  assert.equal(second[3].querySelector("button").textContent, "F");
  assert.equal(nodes.get("d").querySelector("button").textContent, "D2", "changed in place");
  assert.equal(nodes.get("b").isConnected, false, "the row gone is removed");
  assert.equal(document.activeElement, nodes.get("c").querySelector("button"), "the focus stays on its row");
  assert.equal(list.scrollTop, 40, "and the list keeps its scroll");

  // Nothing moved: nothing is moved.
  let moves = 0;
  const after = Element.prototype.after;
  Element.prototype.after = function counting(...n) {
    moves += 1;
    return after.apply(this, n);
  };
  draw([{ id: "c", name: "C" }, { id: "a", name: "A" }, { id: "d", name: "D2" }, { id: "f", name: "F" }, { id: "e", name: "E" }]);
  Element.prototype.after = after;
  assert.equal(moves, 0);

  // One row that moves down: only it moves, so text selected in any other row stays selected (a
  // browser drops the selection of what leaves its place).
  const order = (text) => draw([...text].map((id) => ({ id, name: id.toUpperCase() })));
  for (const [from, to] of [["abc", "bac"], ["abcd", "bcad"], ["abcd", "bcda"], ["abc", "bxac"]]) {
    order(from);
    const moved = [];
    const own = {};
    for (const name of ["after", "before", "append", "prepend"]) {
      own[name] = Element.prototype[name];
      Element.prototype[name] = function counted(...rows) {
        for (const r of rows) if (r instanceof Element && r.parentNode === list) moved.push(r.getAttribute("data-key"));
        return own[name].apply(this, rows);
      };
    }
    order(to);
    Object.assign(Element.prototype, own);
    assert.equal(keys().join(""), to);
    assert.deepEqual(moved, ["a"], `${from} to ${to}: the rows moved`);
  }

  // An update that answers a new row: it takes the old one's place, which is removed, and the
  // focus goes to its element of the same data-focus.
  const made = (item) => sandbox.el("li", {}, sandbox.el("button", { type: "button", "data-focus": "open", text: item.name }));
  const replace = (items) => sandbox.reconcileList(list, items, { key: (i) => i.id, create: made, update: (_, item) => made(item) });
  const items = [{ id: "c", name: "C" }, { id: "a", name: "A" }];
  const before = replace(items);
  assert.equal(list.children.length, 2);
  before[1].querySelector("button").focus();
  const again = replace(items);
  assert.equal(list.children.length, 2, "the replaced rows are gone");
  assert.equal(before[1].isConnected, false);
  assert.equal(again[1].isConnected, true);
  assert.equal(document.activeElement, again[1].querySelector("button"), "the focus moves to the new row's button");
  list.remove();
}

async function windowCases() {
  const list = document.createElement("ul");
  list.setAttribute("id", "long-list");
  body.append(list);
  const items = Array.from({ length: 120 }, (_, i) => ({ id: `r${i + 1}`, name: `Request ${i + 1}` }));
  const row = (item) => sandbox.el("li", {}, sandbox.el("button", { type: "button", text: item.name }));
  const draw = (all) => sandbox.windowList(list, all, { key: (i) => i.id, create: row, page: 50, noun: "requests" });
  const rows = () => list.children;
  draw(items);
  const more = list.nextElementSibling;
  const status = more.nextElementSibling;
  assert.equal(rows().length, 50);
  assert.deepEqual([rows()[0].getAttribute("aria-posinset"), rows()[49].getAttribute("aria-posinset")], ["1", "50"]);
  assert.ok(rows().every((r) => r.getAttribute("aria-setsize") === "120"), "each row says how many there are in all");
  assert.equal(more.localName, "button");
  assert.equal(more.textContent, "Show 50 more");
  assert.equal(more.getAttribute("aria-controls"), "long-list");
  assert.equal(more.hidden, false);
  assert.deepEqual([status.getAttribute("role"), status.className, status.textContent],
    ["status", "visually-hidden", ""], "the first draw says nothing: the rows and the button do");

  // Show more: the next page, the focus on the button while more are left.
  more.focus();
  await fire(more, "click");
  assert.equal(rows().length, 100);
  assert.equal(document.activeElement, more);
  assert.equal(more.textContent, "Show 20 more");
  assert.equal(status.textContent, "Showing 100 of 120 requests");
  // The last page: the button goes, and the focus moves to the first row it drew.
  await fire(more, "click");
  assert.equal(rows().length, 120);
  assert.equal(more.hidden, true);
  assert.equal(document.activeElement, rows()[100].querySelector("button"));
  assert.equal(status.textContent, "Showing 120 of 120 requests");

  // Drawn again with the latest, the rows shown stay shown; how many there are now isn't read
  // out (a live region would speak at each update): the words no longer true are cleared.
  draw(items.slice(1));
  assert.equal(rows().length, 119);
  assert.equal(status.textContent, "", "a live update clears the status, it doesn't speak");
  assert.equal(list.nextElementSibling, more, "one Show more button, whatever the draws");
  list.remove();
  more.remove();
  status.remove();

  // A focused row stays drawn wherever it moved.
  const other = document.createElement("ul");
  body.append(other);
  const drawOther = (all) => sandbox.windowList(other, all, { key: (i) => i.id, create: row, page: 50, noun: "requests" });
  drawOther(items);
  assert.equal(other.children.length, 50);
  other.children[10].querySelector("button").focus();
  drawOther([...items.slice(0, 10), ...items.slice(11, 81), items[10], ...items.slice(81)]);
  assert.equal(other.children.length, 81, "the focused row, now 81st, is drawn");
  assert.equal(other.children[80].getAttribute("data-key"), "r11");
  assert.equal(document.activeElement, other.children[80].querySelector("button"));
  // A short list needs no button nor status.
  const [otherMore, otherStatus] = [other.nextElementSibling, other.nextElementSibling.nextElementSibling];
  document.activeElement = body;
  const short = document.createElement("ul");
  body.append(short);
  sandbox.windowList(short, items.slice(0, 3), { key: (i) => i.id, create: row, page: 50, noun: "requests" });
  assert.equal(short.children.length, 3);
  assert.equal(short.nextElementSibling.hidden, true);
  assert.equal(short.nextElementSibling.nextElementSibling.textContent, "");
  for (const node of [other, otherMore, otherStatus, short]) node.remove();

  // A list off the page with its button (a group not shown) keeps its one Show more.
  const holder = document.createElement("li");
  const off = document.createElement("ul");
  holder.append(off);
  for (let i = 0; i < 3; i += 1) sandbox.windowList(off, items, { key: (i) => i.id, create: row, page: 50, noun: "requests" });
  assert.equal(holder.querySelectorAll(".window-more").length, 1, "one Show more, drawn three times off the page");
  assert.equal(holder.querySelectorAll('[role="status"]').length, 1);
}

async function chunksCases() {
  // A clock the draws move: each item takes 3 ms.
  let now = 0;
  const done = [];
  const drawnAt = [];
  const items = Array.from({ length: 100 }, (_, i) => i);
  const big = sandbox.drawInChunks(items, (item) => {
    drawnAt.push(frames.time);
    now += 3;
    done.push(item);
  }, { budgetMs: 40, now: () => now });
  assert.ok(done.length > 0 && done.length < 100, "the first chunk draws at once, and only some");
  advance(frames.time + 16 * 10);
  assert.deepEqual(done, items, "every item drawn, in order");
  assert.equal(await big.done, true);
  // Each chunk, the items drawn at one time: within its budget, each at a frame of its own.
  const sizes = [...new Set(drawnAt)].map((t) => drawnAt.filter((d) => d === t).length);
  assert.ok(sizes.length > 1 && sizes.every((n) => n * 3 <= 40 + 3), `each chunk within its budget: ${sizes.join(", ")}`);
  assert.deepEqual(drawnAt, [...drawnAt].sort((a, b) => a - b), "a frame apart");

  // Cancelled, it stops at the end of the chunk drawing.
  done.length = 0;
  const stopped = sandbox.drawInChunks(items, (item) => {
    now += 3;
    done.push(item);
  }, { budgetMs: 40, now: () => now });
  const first = done.length;
  stopped.cancel();
  advance(frames.time + 16 * 10);
  assert.equal(done.length, first, "nothing more is drawn");
  assert.equal(await stopped.done, false);
}

/// The peers pane's cards, by name, each its <li>.
const peerCards = () => new Map($("#peer-list").querySelectorAll("li.peer").map((li) => [li.querySelector(".name").textContent, li]));

function peerRowsCases() {
  sandbox.state.peers = [peer(1, 0), peer(2, 0), peer(3, 0)];
  sandbox.renderPeers();
  const before = peerCards();
  assert.deepEqual([...before.keys()], ["w1", "w2", "w3"]);
  const kept = { w1: inside(before.get("w1")), w3: inside(before.get("w3")) };
  const button = before.get("w1").querySelector("button");
  assert.ok(button, "w1's card has a button to keep the focus on");
  button.focus();
  // w2 runs a task: its card alone is drawn again.
  sandbox.state.peers = [peer(1, 0), peer(2, 1), peer(3, 0)];
  sandbox.renderPeers();
  const after = peerCards();
  assert.notEqual(after.get("w2"), before.get("w2"), "the changed peer's card is drawn again");
  for (const name of ["w1", "w3"]) assert.ok(same(inside(after.get(name)), kept[name]), `${name}'s card and all in it are untouched`);
  assert.equal(document.activeElement, button, "the focus stays where it was");
  // The same list again draws nothing.
  const all = inside($("#peer-list"));
  sandbox.renderPeers();
  assert.ok(same(inside($("#peer-list")), all), "an unchanged list draws no card");
  // A peer comes and another goes: the others are kept.
  sandbox.state.peers = [peer(1, 0), peer(2, 1), peer(4, 0)];
  sandbox.renderPeers();
  const moved = peerCards();
  assert.deepEqual([...moved.keys()], ["w1", "w2", "w4"]);
  assert.ok(same(inside(moved.get("w1")), kept.w1) && moved.get("w2") === after.get("w2"));
  assert.equal(document.activeElement, button);
  // On another day the cards' times read differently ("yesterday"): each is drawn again.
  vm.runInContext(`Date.now = () => ${NOW + 24 * 60 * MIN};`, sandbox);
  try {
    sandbox.renderPeers();
    assert.ok([...peerCards()].every(([name, li]) => li !== moved.get(name)), "every card is drawn again on a new day");
  } finally {
    vm.runInContext(`Date.now = () => ${NOW};`, sandbox);
  }
}

async function needsYouRowsCases() {
  const item = (n, why = "Its review waits for you") => ({
    key: `task:${n}`, what: `Step ${n}`, where: "proofkin", why, since_ms: NOW - n * MIN, go: { kind: "task", id: n },
  });
  const items = Array.from({ length: 40 }, (_, i) => item(i + 1));
  sandbox.needsYouDrawStrip(items, items.length);
  const top = () => $("#needs-you-list").children;
  const fold = $("#needs-you-fold").querySelector("details.needs-you-more");
  const folded = fold.querySelector("ol");
  assert.equal(top().length, 5);
  assert.equal(fold.querySelector("summary").textContent, "35 more");
  assert.equal(folded.children.length, 0, "the folded rows aren't drawn while the fold is closed");
  // Opened, it draws a page of them, with Show more for the rest.
  fold.setAttribute("open", "");
  await fire(fold, "toggle");
  assert.equal(folded.children.length, 25);
  const more = folded.nextElementSibling;
  assert.equal(more.textContent, "Show 10 more");
  await fire(more, "click");
  assert.equal(folded.children.length, 35);
  assert.equal(more.hidden, true);

  // One item changes, in the first rows and in the fold: only its row is drawn again.
  const rows = [...top(), ...folded.children];
  const insides = rows.map(inside);
  const go = top()[0].querySelector("[data-needs-you-go]");
  go.focus();
  const changed = items.map((it, i) => (i === 2 || i === 30 ? item(i + 1, "Its pull request needs a person") : it));
  sandbox.needsYouDrawStrip(changed, changed.length);
  const now = [...top(), ...folded.children];
  assert.equal(now.length, rows.length);
  now.forEach((row, i) => {
    if (i === 2 || i === 30) {
      assert.notEqual(row, rows[i], `row ${i + 1} is drawn again`);
      assert.match(row.textContent, /needs a person/);
    } else {
      assert.ok(same(inside(row), insides[i]), `row ${i + 1} is untouched`);
    }
  });
  assert.equal(document.activeElement, go, "the focus stays on its button");
  assert.equal($("#needs-you-fold").querySelector("details.needs-you-more"), fold, "the fold is kept, open");
  assert.equal(fold.hasAttribute("open"), true);

  // A focused row that changes is drawn again with the focus on its new button.
  top()[1].querySelector("[data-needs-you-go]").focus();
  sandbox.needsYouDrawStrip(changed.map((it, i) => (i === 1 ? item(2, "Its merge is held") : it)), changed.length);
  assert.equal(document.activeElement, top()[1].querySelector("[data-needs-you-go]"));
  assert.equal(document.activeElement.dataset.needsYouGo, "task:2");

  // Down to five, nothing is folded.
  sandbox.needsYouDrawStrip(items.slice(0, 5), 5);
  assert.equal($("#needs-you-fold").children.length, 0);
}

function standinRowsCases() {
  for (const id of ["standin-dialog", "standin-setup-dialog", "standin-gap-dialog", "standin-grade-dialog", "confirm-dialog"]) {
    if (!$(`#${id}`)) mount(index, "dialog", `id="${id}"`);
  }
  for (const file of ["markdown.js", "standin.js"]) {
    vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
  }
  const S = vm.runInContext("standinState", sandbox);
  const entry = (n, decision = "answer") => ({
    id: `q${n}`, at_ms: NOW - n * MIN, asker: { name: `Asker ${n}` }, chat_name: "Team chat", decision, question: `Question ${n}?`,
  });
  S.view = "all";
  S.queue = [];
  S.log = { log: [entry(1), entry(2), entry(3)], total: 3 };
  S.logPath = sandbox.standinLogPath();
  sandbox.renderStandinMessages();
  const rows = () => $("#standin-messages").querySelectorAll("li.standin-row");
  const before = rows();
  assert.deepEqual(before.map((li) => li.getAttribute("data-id")), ["q1", "q2", "q3"]);
  const kept = [inside(before[0]), inside(before[2])];
  const button = before[0].querySelector("button");
  button.focus();
  // The second message's decision changes: its row alone is drawn again.
  S.log = { log: [entry(1), entry(2, "take-message"), entry(3)], total: 3 };
  sandbox.renderStandinMessages();
  const after = rows();
  assert.notEqual(after[1], before[1], "the changed message's row is drawn again");
  assert.match(after[1].textContent, /Took a message/);
  assert.ok(same(inside(after[0]), kept[0]) && same(inside(after[2]), kept[1]), "the other rows and all in them are untouched");
  assert.equal(document.activeElement, button, "the focus stays where it was");
  // A newer message comes first: the others are kept as they are.
  S.log = { log: [entry(0), entry(1), entry(2, "take-message"), entry(3)], total: 4 };
  sandbox.renderStandinMessages();
  const newer = rows();
  assert.deepEqual(newer.map((li) => li.getAttribute("data-id")), ["q0", "q1", "q2", "q3"]);
  assert.ok(newer[1] === after[0] && newer[2] === after[1] && newer[3] === after[2]);
  assert.equal(document.activeElement, button);
}

function taskCardsCases() {
  // A time says its day, as the page's does.
  sandbox.stamp = (ms) => `T${ms} seen on ${sandbox.stampDay()}`;
  const reviewed = task(2, "running", {
    pull_request: { number: 7, url: "https://github.com/o/r/pull/7" },
    progress: { peer_reviews: [{ peer: "w1", state: "reviewing", since_ms: NOW - 2 * MIN }] },
  });
  sandbox.state.tasks = [task(1, "running"), reviewed];
  sandbox.renderTasks();
  const card = (id) => $("#task-list").querySelector(`[data-task="${id}"]`);
  const before = [card(1), card(2)];
  assert.match(before[1].textContent, /w1 reviewing, 2 min/);
  const at = (ms, fn) => {
    vm.runInContext(`Date.now = () => ${ms};`, sandbox);
    try {
      fn();
    } finally {
      vm.runInContext(`Date.now = () => ${NOW};`, sandbox);
    }
  };
  // A live update with nothing new for them keeps both cards.
  sandbox.renderTasks({ rows: true });
  assert.ok(card(1) === before[0] && card(2) === before[1], "both cards are kept");
  // A minute on, the card whose pull request a peer reviews says so: it alone is drawn again.
  at(NOW + MIN, () => sandbox.renderTasks({ rows: true }));
  assert.equal(card(1), before[0], "the other card is kept");
  assert.notEqual(card(2), before[1], "the reviewed card is drawn again");
  assert.match(card(2).textContent, /w1 reviewing, 3 min/);
  // On another day every card's times read differently: each is drawn again.
  const later = [card(1), card(2)];
  at(NOW + 24 * 60 * MIN, () => sandbox.renderTasks({ rows: true }));
  assert.ok(card(1) !== later[0] && card(2) !== later[1], "every card is drawn again on a new day");

  // A plan built on plan 10's stopped run: plan 10's card says so, with that plan's state, and
  // says it again as that plan ends, though none of plan 10's own steps changed.
  const planCard = (id) => $("#task-list").querySelector(`[data-plan="${id}"]`);
  Object.assign(sandbox, { stepRetryRequests: new Set(), stepRetryErrors: new Map() });
  const continued = (id) => planCard(id).querySelectorAll("a").map((a) => a.textContent).filter((s) => s.startsWith("Continued in"));
  const stopped = [task(11, "done", { plan: 10, step: "a", run: "r10", finished_ms: NOW }),
    task(12, "failed", { plan: 10, step: "b", run: "r10", finished_ms: NOW })];
  const building = (status) => task(41, status, { plan: 40, step: "fix", shape: { base: "r10:b" }, ...(status === "done" ? { finished_ms: NOW } : {}) });
  sandbox.state.tasks = [...stopped, building("running")];
  sandbox.renderTasks();
  assert.deepEqual(continued(10), ["Continued in plan 40 · running"]);
  sandbox.state.tasks = [...stopped, building("done")];
  sandbox.renderTasks({ rows: true });
  assert.deepEqual(continued(10), ["Continued in plan 40 · done"], "the card says the plan it goes on in ended");

  // A plan of project web resumed by one of project shop: the card says each project's merge order,
  // and says it again as the resumed run's project, not the first, changes its own.
  const repos = (...slugs) => slugs.map((repo) => ({ repo }));
  const opens = (id, plan, project, repo, more) => task(id, "failed", {
    plan, step: `pr${id}`, pull_request: { title: "x" }, shape: { project, repo, repo_host: "github.com" }, finished_ms: NOW, ...more,
  });
  const order = (id) => planCard(id).querySelectorAll(".plan-pull-repos")
    .map((list) => list.children.map((li) => li.children[0].textContent).join(" "));
  const web = { name: "web", repos: repos("o/a", "o/b") };
  sandbox.state.projects = [web, { name: "shop", repos: repos("o/c", "o/d") }];
  sandbox.state.tasks = [opens(51, 50, "web", "o/a", { run: "r50" }), opens(52, 50, "web", "o/b", { run: "r50" }),
    opens(61, 60, "shop", "o/c", { run: "r60", resumes: "r50" }), opens(62, 60, "shop", "o/d", { run: "r60", resumes: "r50" })];
  sandbox.renderTasks();
  assert.deepEqual(order(50), ["o/a o/b", "o/c o/d"]);
  sandbox.state.projects = [web, { name: "shop", repos: repos("o/d", "o/c") }];
  sandbox.renderTasks({ rows: true });
  assert.deepEqual(order(50), ["o/a o/b", "o/d o/c"], "the card says the resumed run's project's new order");

  // A failed step a queued resume follows waits on no one; once its retry is cancelled in place
  // (the same task object), its family needs its owner, drawn whole.
  const queued = task(22, "failed", { plan: 20, step: "b", retry: { kind: "queued" }, finished_ms: NOW });
  sandbox.state.tasks = [task(21, "running", { plan: 20, step: "a" }), queued];
  sandbox.renderTasks();
  assert.ok(planCard(20).closest("#task-group-running"), "it runs, its retry queued");
  queued.retry = null;
  sandbox.renderTasks();
  assert.ok(planCard(20).closest("#task-group-needs"), "its retry cancelled, it needs you");

  // A running task's card drawn again as it goes on: the focus on its Cancel moves to the new one.
  sandbox.state.tasks = [task(1, "running")];
  sandbox.renderTasks();
  const cancel = () => card(1).querySelector('[aria-label="Cancel task #1"]');
  const was = cancel();
  was.focus();
  sandbox.state.tasks = [task(1, "running", { progress: { text: "Reading the code" } })];
  sandbox.renderTasks({ rows: true });
  assert.notEqual(cancel(), was, "the card is drawn again");
  assert.equal(document.activeElement, cancel(), "its new Cancel has the focus");

  // A finished task's checkbox keeps the focus as Tasks is drawn whole; its group drawn again
  // alone after (as Show more does) leaves the focus where it went since.
  sandbox.state.tasks = [task(3, "done", { finished_ms: NOW }), task(4, "done", { finished_ms: NOW })];
  sandbox.renderTasks();
  const box = () => $("#task-list").querySelector('[data-clear="task:3"]');
  const first = box();
  first.focus();
  sandbox.renderTasks();
  assert.equal(box(), first, "drawn whole, a card that says the same stays");
  assert.equal(document.activeElement, first, "with its focus");
  sandbox.state.tasks = [task(3, "done", { finished_ms: NOW, title: "Renamed" }), sandbox.state.tasks[1]];
  sandbox.renderTasks();
  assert.notEqual(box(), first, "the card is made again");
  assert.equal(document.activeElement, box(), "its new checkbox has the focus");
  const toggle = $("#task-list").querySelector("[data-group-toggle]");
  toggle.focus();
  const group = box().closest("ol");
  sandbox.windowList(group, group.windowItems, group.windowOptions);
  assert.equal(document.activeElement, toggle, "the group's draw leaves the focus where it is");
}

/// Issue #5173: where a reader of 60 plans is, whatever an update brings. The browser's part is
/// played: each card has a height, the pane scrolls, and an element taken off the page loses the
/// focus to <body>.
async function tasksPlaceCases() {
  const heights = new Map();
  const pane = $("#tasks-pane");
  const list = $("#task-list");
  const planCards = () => list.querySelectorAll("[data-plan]");
  const box = (top, height) => ({ x: 0, y: top, left: 0, right: 0, width: 400, top, height, bottom: top + height });
  // Approval 1's card is above the list: its warning, once it shows, pushes the cards down.
  const warning = document.createElement("p");
  warning.setAttribute("id", "approval-review-error-1");
  warning.hidden = true;
  pane.append(warning);
  sandbox.state.approvals = [{ id: 1 }];
  // Where the panes are under each other, the page scrolls, with `above` px of it over Tasks.
  const page = { scrollTop: 0, clientHeight: 800, above: 0 };
  Element.prototype.getBoundingClientRect = function laidOut() {
    if (this === pane) return box(0, 800);
    if (this.matches(".pane-head")) return box(0, 40);
    let top = 40 + (warning.hidden ? 0 : 90) - pane.scrollTop + page.above - page.scrollTop;
    for (const card of planCards()) {
      const height = heights.get(card.getAttribute("data-plan")) ?? 500;
      if (card === this) return box(top, height);
      top += height;
    }
    return box(0, 0);
  };
  const remove = Element.prototype.remove;
  Element.prototype.remove = function removed() {
    remove.call(this);
    if (this.contains(document.activeElement)) document.activeElement = body;
  };
  // What the find hides (display: none) takes no focus.
  const focus = Element.prototype.focus;
  Element.prototype.focus = function focused(options) {
    if (!this.closest(".pane-find-miss")) focus.call(this, options);
  };
  Object.assign(pane, { scrollTop: 0, scrollHeight: 30000, clientHeight: 800 });
  let freeze = null;
  const made = {};
  const planNode = sandbox.planNode;
  Object.assign(sandbox, {
    getComputedStyle: () => ({ overflowY: "auto" }), openOverlaps: new Set(), openRounds: new Set(),
    stepRetryRequests: new Set(), stepRetryErrors: new Map(), api: async () => ({ freeze }),
    planNode: (id, ...rest) => {
      made[id] = (made[id] ?? 0) + 1;
      return planNode(id, ...rest);
    },
  });
  const plan = (id, more = {}) => task(id * 10, "running", {
    plan: id, step: "build", paused: { overlaps: [{ plan: 900, message: "Plan 900 changes it too", files: ["a.rs"] }] },
    // What the agent says the plan can be told now (#5226).
    plan_run: { actions: ["pause", "cancel"] }, ...more,
  });
  const plans = Array.from({ length: 60 }, (_, i) => plan(100 + i));
  sandbox.state.tasks = plans;
  sandbox.renderTasks();
  const card = (id) => list.querySelector(`[data-plan="${id}"]`);
  const shared = () => card(130).querySelectorAll("summary").find((s) => s.textContent === "View shared files");
  const offset = () => card(130).getBoundingClientRect().top;
  const problems = [];
  const check = (got, want, what) => {
    if (got !== want) problems.push(`${what}: ${got}, not ${want}`);
  };
  /// The reader at plan 130, its disclosure open with the focus, as `act` brings an update.
  const reading = async (what, act, { changed = [], whole = false, focus = "View shared files" } = {}) => {
    pane.scrollTop += offset() - 60;
    shared().parentNode.setAttribute("open", "");
    shared().focus();
    const before = new Map(planCards().map((n) => [n.getAttribute("data-plan"), n]));
    for (const id of Object.keys(made)) delete made[id];
    document.scrolledTo = null;
    await act();
    sandbox.flushRedraws();
    check(document.scrolledTo, null, `${what}: what a focus scrolled to`);
    check(offset(), 60, `${what}: the card in view's offset`);
    const active = document.activeElement;
    check(active === body ? "<body>" : active.textContent, focus, `${what}: the focus`);
    const others = Object.keys(made).filter((id) => !changed.includes(Number(id)));
    // Drawn whole, each card is made to see what it says, and those that say the same stay.
    if (!whole) check(others.length, 0, `${what}: unchanged cards made`);
    const replaced = planCards().filter((n) => {
      const id = n.getAttribute("data-plan");
      return before.has(id) && before.get(id) !== n && !changed.includes(Number(id));
    });
    check(replaced.length, 0, `${what}: unchanged cards replaced`);
  };
  const live = (tasks) => () => {
    sandbox.state.tasks = tasks;
    sandbox.requestRedraw("tasks", { rows: true });
  };
  sandbox.state.mergeFreeze = null;
  plans.unshift(plan(99, { pull_request: { title: "x" } }));
  sandbox.state.tasks = plans;
  sandbox.renderTasks({ rows: true });
  await reading("the merge freeze read again, unchanged", () => sandbox.loadMergeFreezeSetting());
  await reading("the merges held", async () => {
    freeze = { by: "Alice", at_ms: NOW };
    await sandbox.loadMergeFreezeSetting();
  }, { changed: [99] });
  check(made[99], 1, "the merges held: the pull request step's card made");
  // Reads that overlap, and one that a save overtakes: an older answer that comes last is dropped,
  // so the setting and the card go on saying the same.
  const api = sandbox.api;
  const held = freeze;
  const answers = [];
  sandbox.api = () => new Promise((resolve, reject) => { answers.push({ resolve, reject }); });
  const saysHeld = () => /held/i.test(card(99).textContent);
  const agree = (want, what) => {
    sandbox.flushRedraws();
    check(Boolean(sandbox.state.mergeFreeze), want, `${what}: the setting says held`);
    check(saysHeld(), want, `${what}: the card says held`);
  };
  agree(true, "before the reads");
  const older = sandbox.loadMergeFreezeSetting();
  const newer = sandbox.loadMergeFreezeSetting();
  answers[1].resolve({ freeze: null });
  await newer;
  agree(false, "the newer read answered");
  answers[0].resolve({ freeze: held });
  await older;
  agree(false, "the older read answered last");
  const overtaken = sandbox.loadMergeFreezeSetting();
  const save = sandbox.changeMergeFreezeSetting();
  answers[3].resolve({ freeze: held });
  await save;
  answers[2].resolve({ freeze: null });
  for (let i = 0; i < 5; i += 1) await null;
  agree(true, "a read from before a save answered after it");
  check(answers.length, 5, "and it is read again: reads and saves");
  answers[4].resolve({ freeze: held });
  await overtaken;
  agree(true, "that read again answered");
  // The newest read failed: the older one's answer is still the latest known.
  const good = sandbox.loadMergeFreezeSetting();
  const bad = sandbox.loadMergeFreezeSetting();
  answers[6].reject(new Error("offline"));
  await bad;
  answers[5].resolve({ freeze: null });
  await good;
  agree(false, "the newest read failed");
  sandbox.api = api;
  await sandbox.loadMergeFreezeSetting();
  agree(true, "read again");
  await reading("a card above comes", live([...plans, plan(200)]), { changed: [200] });
  await reading("a card above goes", live(plans), { changed: [200] });
  heights.set("159", 1700);
  await reading("a card above that grew is drawn", () => {
    heights.set("159", 500);
    pane.scrollTop += offset() - 60;
    sandbox.state.tasks = plans.map((t) => (t.plan === 159 ? { ...t, progress: { text: "Much more" } } : t));
    const draw = sandbox.planNode;
    sandbox.planNode = (...args) => {
      heights.set("159", 1700);
      return draw(...args);
    };
    sandbox.requestRedraw("tasks", { rows: true });
    sandbox.flushRedraws();
    sandbox.planNode = draw;
  }, { changed: [159] });
  await reading("its own card changes", live(plans.map((t) => (t.plan === 130 ? { ...t, progress: { text: "Next" } } : t))), { changed: [130, 159] });
  sandbox.state.tasks = plans;
  sandbox.renderTasks({ rows: true });
  await reading("the whole list drawn again", () => sandbox.renderTasks(), { whole: true });
  // What a request of the owner's shows on one card: drawn whole, that card alone is replaced.
  await reading("another plan pausing", () => {
    sandbox.pauseRequests.set("140:", "Pausing…");
    sandbox.renderTasks();
  }, { whole: true, changed: [140] });
  assert.match(card(140).textContent, /Pausing…/);
  sandbox.pauseRequests.clear();
  sandbox.renderTasks();
  // Its steps opened since it was made, the card is kept with them; folded again too.
  const steps = card(130).querySelector("details.plan-steps");
  for (const open of [false, true]) {
    if (open) steps.setAttribute("open", "");
    else steps.removeAttribute("open");
    sandbox.openPlans.set(130, open);
    await reading(`drawn whole, its steps ${open ? "open" : "folded"}`, () => sandbox.renderTasks(), { whole: true });
    check(card(130).querySelector("details.plan-steps") === steps && steps.hasAttribute("open"), open, `its steps, ${open ? "open" : "folded"}`);
  }
  // The filters' toolbar draws Tasks as this does: the cards it keeps are the same elements.
  await reading("the sort changed and back", async () => {
    const sort = document.querySelector("#task-filter-host select");
    const was = sort.value;
    for (const value of ["oldest", was]) {
      sort.value = value;
      await fire(sort, "change");
    }
  });
  // What a card says of a peer, beyond its own task: only that card is drawn again.
  vm.runInContext(fs.readFileSync(path.join(ui, "plan-priority.js"), "utf8"), sandbox, { filename: "plan-priority.js" });
  vm.runInContext(statement("const MOVE_WAITING_PHASES"), sandbox, { filename: "app.js" });
  const queued = plans.map((t) => (t.plan === 140 ? { ...t, progress: { phase: "queued" } } : t.plan === 141
    ? { ...t, status: "waiting", card: { kind: "model", peer: "w1", model: { name: "m-1" } } } : t));
  sandbox.state.tasks = queued;
  sandbox.renderTasks();
  const w1 = (place, more = {}) => peersOf([{
    ...peer(1, 1), queue: { ranked: true, tasks: [{ origin: { plan: 140, step: "build" }, place }] }, ...more,
  }]);
  await reading("a step queued at a peer", () => send(w1(2)), { changed: [140] });
  assert.match(card(140).textContent, /2nd in line on w1/);
  await reading("its place moving up", () => send(w1(1)), { changed: [140] });
  assert.match(card(140).textContent, /1st in line on w1/);
  await reading("the same peers again", () => send(w1(1)));
  const refusal = { provider: "copilot", model: "m-1", since_ms: NOW - MIN, skipped_until_ms: NOW + MIN };
  await reading("a peer's model refused", () => send(w1(1, { model_warnings: [refusal] })), { changed: [141] });
  assert.match(card(141).textContent, /refused m-1/);
  // Above Tasks, a request's warning shows.
  await reading("a sign-off left to the owner", () => send({ type: "approval-review-changed", id: 1, reason: "No answer" }));
  assert.equal(warning.hidden, false);
  // The card with the focus no longer matches the find, which hides it: the nearest that shows has it.
  const found = (ids) => plans.map((t) => (ids.includes(t.plan) ? { ...t, progress: { text: "findme" } } : t));
  const query = sandbox.paneFindQuery;
  sandbox.paneFindQuery = () => "findme";
  live(found([130, 140]))();
  sandbox.flushRedraws();
  shared().focus();
  live(found([140]))();
  sandbox.flushRedraws();
  check(document.activeElement.closest("[data-plan]")?.getAttribute("data-plan"), "140", "its card hidden by the find, the focus is in plan");
  // A card that says the same is kept as the find hides it, and the browser takes the focus off it
  // at once or only as it next renders; a focus that went elsewhere meanwhile stays there.
  const elsewhere = document.createElement("button");
  body.append(elsewhere);
  for (const [what, during, want] of [
    ["before the browser drops the focus", () => {}, "140"],
    ["once the browser dropped the focus", () => { document.activeElement = body; }, "140"],
    ["the focus moved elsewhere", () => elsewhere.focus(), "elsewhere"],
  ]) {
    sandbox.paneFindQuery = query;
    sandbox.renderTasks({ rows: true });
    const kept = card(130);
    shared().focus();
    sandbox.paneFindQuery = () => "findme";
    sandbox.keepTasksPlace(() => {
      sandbox.renderTasks({ rows: true });
      during();
    });
    check(card(130) === kept && kept.matches(".pane-find-miss"), true, `${what}: its card is kept, hidden`);
    const at = document.activeElement;
    check(at === elsewhere ? "elsewhere" : at.closest("[data-plan]")?.getAttribute("data-plan"), want, `${what}: the focus is in`);
  }
  elsewhere.remove();
  sandbox.paneFindQuery = query;
  // The toggle of a group that goes: the focus goes to Tasks' heading, not to some card.
  live([...plans, task(5, "done", { finished_ms: NOW })])();
  sandbox.flushRedraws();
  const toggle = list.querySelectorAll("[data-group-toggle]").find((b) => b.getAttribute("data-group-toggle") !== "running");
  toggle.focus();
  live(plans)();
  sandbox.flushRedraws();
  check(toggle.isConnected, false, "the finished task's group stays");
  check(document.activeElement.getAttribute("id"), "tasks-h", "its group gone, the focus is on");
  // At its very top the pane stays there, so that what comes first shows.
  pane.scrollTop = 0;
  document.activeElement = body;
  live([...plans, plan(201)])();
  sandbox.flushRedraws();
  check(pane.scrollTop, 0, "at the top, a card that comes first scrolls the pane by");
  // But with the focus or selected text in a card, someone reads there.
  live(plans)();
  sandbox.flushRedraws();
  sandbox.getSelection = () => ({ isCollapsed: false, anchorNode: planCards()[3].querySelector(".task-title") });
  live([...plans, plan(201)])();
  sandbox.flushRedraws();
  check(pane.scrollTop, 500, "at the top with text selected in a card, a card that comes first scrolls the pane by");
  delete sandbox.getSelection;
  live(plans)();
  sandbox.flushRedraws();
  pane.scrollTop = 0;
  // The panes under each other: the page scrolls. With Tasks wholly below the window, the reader is
  // at what is above it, and nothing scrolls; a card's first pixel in view is enough to keep it.
  const columns = sandbox.getComputedStyle;
  sandbox.getComputedStyle = () => ({ overflowY: "visible" });
  document.scrollingElement = page;
  document.activeElement = body;
  page.above = 2000;
  const top = planCards()[0].getBoundingClientRect().top;
  for (const [scrolled, want, what] of [
    [300, 300, "Tasks far below the window"],
    [top - 800, top - 800, "the first card right below the window"],
    [top - 799, top - 299, "the first card's top in view"],
  ]) {
    page.scrollTop = scrolled;
    live([...plans, plan(201)])();
    sandbox.flushRedraws();
    check(page.scrollTop, want, `${what}, a card that comes first leaves the page at`);
    live(plans)();
    sandbox.flushRedraws();
  }
  Object.assign(page, { scrollTop: 0, above: 0 });
  sandbox.getComputedStyle = columns;
  delete document.scrollingElement;
  planCards()[0].querySelector("summary").focus();
  live([...plans, plan(201)])();
  sandbox.flushRedraws();
  check(pane.scrollTop, 500, "at the top with the focus in a card, a card that comes first scrolls the pane by");
  // Last, the disclosure gone: the card's heading has the focus. Then the card too: one still there.
  const title = card(130).querySelector(".task-title").textContent;
  await reading("the focused control goes", live(plans.map((t) => (t.plan === 130 ? { ...t, paused: null } : t))), { changed: [130], focus: title });
  card(130).querySelector(".task-title").focus();
  live(plans.filter((t) => t.plan !== 130))();
  sandbox.flushRedraws();
  assert.equal(problems.join("\n"), "", "the reader's place");
  assert.ok(list.contains(document.activeElement), "the focused card gone, the focus is on one still in Tasks");
}

const sections = {
  coalesce: coalesceCases, "tasks-place": tasksPlaceCases, collapsed: collapsedCases, background: backgroundCases, details: detailsCases,
  reconcile: reconcileCases, window: windowCases, chunks: chunksCases,
  "peer-rows": peerRowsCases, "needs-you-rows": needsYouRowsCases, "standin-rows": standinRowsCases,
  "task-cards": taskCardsCases,
};
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
