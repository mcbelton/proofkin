// Cases for the filter-and-sort toolbar a pane's sections share (ui/pane-filter.js, #2497), run
// by tests/ui.rs: its pure helpers (the address, the storage, the matching and the words), then
// the toolbar as a section draws it, with app.js's own el, on the small fake page of
// tests/fake-page.cjs, in a window whose address, history, storage and timers the test plays.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, body, fire } = require("./fake-page.cjs");
const { loadApp } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, HTMLElement: Element, URLSearchParams, console });
vm.runInContext(fs.readFileSync(path.join(ui, "pane-filter.js"), "utf8"), sandbox, { filename: "pane-filter.js" });
const F = vm.runInContext(`({ paneFilterRoute, paneFilterFromHash, paneFilterHash, paneFilterClean, paneFilterKey,
  paneFilterLoad, paneFilterSave, paneFilterApply, paneFilterCount, paneFilterStatus, paneFilterProfile, paneFilterBar,
  PANE_FILTER_SAY_MS })`, sandbox);
// Objects made in the page's context compare by their JSON here.
const plain = (value) => JSON.parse(JSON.stringify(value));

// ---------- a section: tasks with a status and a peer ----------
const SPEC = {
  id: "tasks", pane: "tasks", prefix: "", label: "Tasks",
  chips: [
    { value: "running", label: "Running", test: (t) => t.status === "running" },
    { value: "failed", label: "Failed", test: (t) => t.status === "failed" },
    { value: "done", label: "Done", test: (t) => t.status === "done" },
    { param: "peer", value: "carol", label: "Carol's", test: (t) => t.peer === "carol" },
  ],
  sorts: [
    { value: "newest", label: "Newest first", compare: (a, b) => b.at - a.at },
    { value: "oldest", label: "Oldest first", compare: (a, b) => a.at - b.at },
  ],
};
// Another section of the same pane, whose parameters start with "runs-".
const RUNS = { ...SPEC, id: "runs", prefix: "runs-", label: "Evidence runs" };
const TASKS = [
  { id: 1, status: "done", peer: "bob", at: 10 },
  { id: 2, status: "failed", peer: "carol", at: 30 },
  { id: 3, status: "running", peer: "carol", at: 20 },
  { id: 4, status: "failed", peer: "bob", at: 40 },
];
const ids = (list) => list.map((t) => t.id);

/** Storage as the browser's localStorage, optionally refusing every call. */
function fakeStorage(refuse = false) {
  const map = new Map();
  const check = () => {
    if (refuse) throw new Error("SecurityError: storage is blocked");
  };
  return {
    map,
    getItem: (k) => (check(), map.has(k) ? map.get(k) : null),
    setItem: (k, v) => (check(), map.set(k, String(v))),
    removeItem: (k) => (check(), map.delete(k)),
  };
}

// ---------- the address ----------
function addressCases() {
  const route = F.paneFilterRoute("#tasks?is=failed&sort=oldest");
  assert.equal(route.pane, "tasks");
  assert.deepEqual(route.params.getAll("is"), ["failed"]);
  for (const other of ["", "#", "#t=abc123", "#settings/agent", "tasks?is=failed"]) {
    assert.equal(F.paneFilterRoute(other), null, `${other} isn't a pane's address`);
  }

  // A shared link: repeated chips of one parameter, and the sort; unknown ones are dropped.
  const linked = F.paneFilterFromHash(SPEC, "#tasks?q=build&is=failed&is=bogus&is=running&peer=carol&sort=oldest");
  assert.equal(linked.given, true);
  assert.deepEqual(plain(linked.state), { on: { is: ["running", "failed"], peer: ["carol"] }, sort: "oldest" },
    "chips in the spec's order, an unknown chip left out, the find bar's q left to it");
  assert.deepEqual(plain(F.paneFilterFromHash(SPEC, "#tasks?sort=sideways")), { state: { on: {}, sort: "newest" }, given: true },
    "an unknown sort is the default");
  assert.deepEqual(plain(F.paneFilterFromHash(SPEC, "#tasks?q=build")), { state: { on: {}, sort: "newest" }, given: false },
    "an address without the section's parameters gives none");
  assert.equal(F.paneFilterFromHash(SPEC, "#settings/agent"), null, "another page's address");
  assert.deepEqual(plain(F.paneFilterFromHash(RUNS, "#tasks?is=failed&runs-is=done&runs-sort=oldest").state),
    { on: { is: ["done"] }, sort: "oldest" }, "each section reads only its own parameters");

  const failed = { on: { is: ["failed"] }, sort: "newest" };
  const none = { on: {}, sort: "newest" };
  assert.equal(F.paneFilterHash(SPEC, "", failed), "#tasks?is=failed", "from the main page");
  assert.equal(F.paneFilterHash(SPEC, "#", failed), "#tasks?is=failed");
  assert.equal(F.paneFilterHash(SPEC, "#tasks?q=build+fix&runs-is=done", { on: { is: ["running", "failed"] }, sort: "oldest" }),
    "#tasks?q=build+fix&runs-is=done&is=running&is=failed&sort=oldest", "keeps the find bar's and other sections' parameters");
  assert.equal(F.paneFilterHash(SPEC, "#tasks?q=x&is=failed&sort=oldest", none), "#tasks?q=x", "the defaults leave no parameter");
  assert.equal(F.paneFilterHash(SPEC, "#tasks?is=failed", none), "#tasks");
  assert.equal(F.paneFilterHash(SPEC, "", none), null, "the main page stays as it is");
  assert.equal(F.paneFilterHash(SPEC, "#tasks?is=failed", failed), null, "nothing to change");
  assert.equal(F.paneFilterHash(SPEC, "#settings/agent", failed), null, "another page's address stays");
  assert.equal(F.paneFilterHash(SPEC, "#t=abc", failed), null, "a sign-in link stays");
  assert.equal(F.paneFilterHash(SPEC, "#start", failed), null, "Get started stays");
  assert.equal(F.paneFilterHash(SPEC, "#settings", failed), null);
  assert.equal(F.paneFilterHash(SPEC, "#runs?a=1", failed), null, "another pane's address stays");
  // An in-page link (Resumed in plan 41, #plan-41) set the address: it is the main page's still.
  assert.equal(F.paneFilterHash(SPEC, "#plan-41", failed), "#tasks?is=failed");
  assert.equal(F.paneFilterHash(SPEC, "#plan-41", none), "", "the defaults: the main page's own address");
  // What one writes, the other reads back.
  const state = { on: { is: ["failed"], peer: ["carol"] }, sort: "oldest" };
  assert.deepEqual(plain(F.paneFilterFromHash(SPEC, F.paneFilterHash(SPEC, "", state)).state), state);
}

// ---------- the storage ----------
function storageCases() {
  const storage = fakeStorage();
  const key = F.paneFilterKey("work", SPEC);
  assert.equal(key, "proofkin-pane-filter:work:tasks");
  assert.notEqual(F.paneFilterKey("home", SPEC), key, "each profile keeps its own");
  assert.notEqual(F.paneFilterKey("work", RUNS), key, "each section keeps its own");

  assert.deepEqual(plain(F.paneFilterLoad(storage, key, SPEC)), { on: {}, sort: "newest" }, "nothing kept: the defaults");
  const state = { on: { is: ["failed"] }, sort: "oldest" };
  assert.equal(F.paneFilterSave(storage, key, SPEC, state), true);
  assert.deepEqual(plain(F.paneFilterLoad(storage, key, SPEC)), state);
  assert.equal(F.paneFilterSave(storage, key, SPEC, { on: {}, sort: "newest" }), true);
  assert.equal(storage.map.has(key), false, "the defaults are forgotten, not kept");

  storage.map.set(key, "{not json");
  assert.deepEqual(plain(F.paneFilterLoad(storage, key, SPEC)), { on: {}, sort: "newest" }, "what isn't a state: the defaults");
  storage.map.set(key, JSON.stringify({ on: { is: ["gone", "done"] }, sort: "gone" }));
  assert.deepEqual(plain(F.paneFilterLoad(storage, key, SPEC)), { on: { is: ["done"] }, sort: "newest" },
    "a chip or sort the section no longer has is dropped");
  // One it split into others stands for them, from the storage or an older link (#4602).
  const split = { ...SPEC, renamed: { is: { ended: ["failed", "done"] } } };
  storage.map.set(key, JSON.stringify({ on: { is: ["ended", "running"] }, sort: "newest" }));
  assert.deepEqual(plain(F.paneFilterLoad(storage, key, split)), { on: { is: ["running", "failed", "done"] }, sort: "newest" });
  assert.deepEqual(plain(F.paneFilterFromHash(split, "#tasks?is=ended").state.on), { is: ["failed", "done"] });

  const blocked = fakeStorage(true);
  assert.deepEqual(plain(F.paneFilterLoad(blocked, key, SPEC)), { on: {}, sort: "newest" }, "blocked storage: the defaults");
  assert.equal(F.paneFilterSave(blocked, key, SPEC, state), false, "blocked storage says so");
  assert.deepEqual(plain(F.paneFilterLoad(null, key, SPEC)), { on: {}, sort: "newest" });
}

// ---------- the matching and the words ----------
function matchCases() {
  const items = TASKS.slice();
  assert.deepEqual(ids(F.paneFilterApply(SPEC, { on: {}, sort: "newest" }, items)), [4, 2, 3, 1], "no chip: all, newest first");
  assert.deepEqual(ids(F.paneFilterApply(SPEC, { on: { is: ["failed"] }, sort: "oldest" }, items)), [2, 4]);
  assert.deepEqual(ids(F.paneFilterApply(SPEC, { on: { is: ["failed", "running"] }, sort: "oldest" }, items)), [3, 2, 4],
    "chips of one parameter: any of them");
  assert.deepEqual(ids(F.paneFilterApply(SPEC, { on: { is: ["failed", "running"], peer: ["carol"] }, sort: "oldest" }, items)), [3, 2],
    "chips of different parameters: all of them");
  assert.deepEqual(ids(F.paneFilterApply(SPEC, { on: { is: ["done"], peer: ["carol"] }, sort: "newest" }, items)), []);
  assert.deepEqual(ids(items), [1, 2, 3, 4], "the section's own list stays as it was");

  assert.equal(F.paneFilterCount(3, 41, true), "3 of 41");
  assert.equal(F.paneFilterCount(41, 41, false), "41");
  assert.equal(F.paneFilterStatus(3, 41, true), "3 of 41 shown");
  assert.equal(F.paneFilterStatus(3, 41, true, "Oldest first"), "3 of 41 shown, oldest first");
  assert.equal(F.paneFilterStatus(41, 41, false), "All 41 shown");
  assert.equal(F.paneFilterStatus(0, 41, true), "None of 41 shown. Clear shows them all.");
  assert.equal(F.paneFilterStatus(0, 0, false, "Oldest first"), "Nothing to show");
}

// ---------- the toolbar ----------
/** A window whose address, history and timers the test plays. */
function fakeWindow(hash = "") {
  const listeners = {};
  const timers = new Map();
  let next = 1;
  const win = {
    location: { hash, pathname: "/", search: "" },
    replaced: [],
    history: {
      replaceState(_, __, url) {
        win.replaced.push(url);
        win.location.hash = url.startsWith("#") ? url : "";
      },
    },
    addEventListener: (type, fn) => (listeners[type] ??= []).push(fn),
    setTimeout(fn, ms) {
      assert.equal(ms, F.PANE_FILTER_SAY_MS);
      timers.set(next, fn);
      return next++;
    },
    clearTimeout: (id) => timers.delete(id),
    /** Runs the timers waiting now: how many. */
    flush() {
      const due = [...timers.values()];
      timers.clear();
      for (const fn of due) fn();
      return due.length;
    },
    /** Opens `url` in this tab, as a link or the address bar does. */
    go(url) {
      win.location.hash = url;
      for (const fn of listeners.hashchange ?? []) fn();
    },
  };
  return win;
}

/** A section drawn as the page would: the toolbar once, then its list from bar.apply. */
function section(win, storage, { profile = "work", items = TASKS.slice() } = {}) {
  const host = document.createElement("section");
  const list = document.createElement("ol");
  const view = { items, drawn: 0 };
  const redraw = () => {
    view.drawn += 1;
    list.replaceChildren(...view.bar.apply(view.items).map((t) => sandbox.el("li", { "data-task": t.id }, `task ${t.id}`)));
  };
  view.bar = F.paneFilterBar(SPEC, { win, storage, profile, onChange: redraw });
  host.append(view.bar.node, list);
  body.replaceChildren(host);
  redraw();
  view.list = list;
  view.redraw = redraw;
  return view;
}

const $ = (s) => document.querySelector(s);
const chip = (value) => $(`#tasks-filter [data-chip="${value}"]`);
const shownIds = (view) => view.list.children.map((li) => Number(li.getAttribute("data-task")));
const statusText = () => $("#tasks-filter-status").textContent;

async function toolbarCases() {
  // Labels and keyboard: native buttons and a labelled select, in one named group.
  let win = fakeWindow();
  let storage = fakeStorage();
  let view = section(win, storage);
  const bar = $("#tasks-filter");
  assert.equal(bar.getAttribute("role"), "group");
  assert.equal(bar.getAttribute("aria-label"), "Filter and sort Tasks");
  const chips = bar.querySelectorAll(".pane-filter-chip");
  assert.deepEqual(chips.map((c) => c.textContent), ["Running", "Failed", "Done", "Carol's"]);
  for (const c of chips) {
    assert.equal(c.localName, "button");
    assert.equal(c.getAttribute("type"), "button");
    assert.equal(c.getAttribute("aria-pressed"), "false");
    assert.equal(c.getAttribute("aria-label"), null, "a chip's name is its words");
  }
  assert.equal($(".pane-filter-chips").getAttribute("aria-labelledby"), "tasks-filter-show");
  assert.equal($("#tasks-filter-show").textContent, "Show only");
  assert.equal($('label[for="tasks-filter-sort"]').textContent, "Sort");
  assert.deepEqual($("#tasks-filter-sort").querySelectorAll("option").map((o) => o.textContent), ["Newest first", "Oldest first"]);
  const clear = $("#tasks-filter-clear");
  assert.equal(clear.textContent, "Clear");
  assert.equal(clear.getAttribute("aria-disabled"), "true", "nothing to clear yet, but it stays focusable");
  assert.equal($("#tasks-filter-status").getAttribute("role"), "status");
  assert.equal($("#tasks-filter-count").textContent, "4");
  assert.deepEqual(shownIds(view), [4, 2, 3, 1]);
  assert.equal(win.flush(), 1);
  assert.equal(statusText(), "", "the whole list isn't announced as the page opens");

  // A chip: pressed, the list shows only its matches, kept in storage and the address; focus
  // stays on it while the list is drawn again.
  chip("failed").focus();
  await fire(chip("failed"), "click");
  assert.equal(chip("failed").getAttribute("aria-pressed"), "true");
  assert.deepEqual(shownIds(view), [4, 2]);
  assert.equal($("#tasks-filter-count").textContent, "2 of 4");
  assert.equal(document.activeElement, chip("failed"), "focus stays on the chip");
  assert.equal(clear.getAttribute("aria-disabled"), "false");
  assert.deepEqual(win.replaced, ["#tasks?is=failed"]);
  assert.deepEqual(JSON.parse(storage.map.get("proofkin-pane-filter:work:tasks")), { on: { is: ["failed"] }, sort: "newest" });
  assert.equal(statusText(), "", "said once the list settles");
  assert.equal(win.flush(), 1, "one status for the change and its redraw");
  assert.equal(statusText(), "2 of 4 shown");

  // Another chip of the same parameter adds its matches; the sort reorders them.
  await fire(chip("running"), "click");
  $("#tasks-filter-sort").value = "oldest";
  await fire($("#tasks-filter-sort"), "change");
  assert.deepEqual(shownIds(view), [3, 2, 4]);
  assert.equal(win.location.hash, "#tasks?is=running&is=failed&sort=oldest");
  win.flush();
  assert.equal(statusText(), "3 of 4 shown, oldest first");

  // Live updates keep the filters: a card that stops matching leaves, the counts change, the
  // status speaks once they settle, and only when what it says changed.
  chip("failed").focus();
  view.items = TASKS.map((t) => (t.id === 3 ? { ...t, status: "done" } : t)).concat({ id: 5, status: "done", at: 50 });
  view.redraw();
  view.redraw();
  assert.deepEqual(shownIds(view), [2, 4]);
  assert.equal($("#tasks-filter-count").textContent, "2 of 5");
  assert.equal(document.activeElement, chip("failed"), "focus stays on its control while the list redraws");
  assert.equal(win.flush(), 1, "debounced: two redraws, one status");
  assert.equal(statusText(), "2 of 5 shown, oldest first");
  view.redraw();
  win.flush();
  assert.equal(statusText(), "2 of 5 shown, oldest first", "the same count isn't said again");
  $("#tasks-filter-status").textContent = "(said before)";
  view.redraw();
  win.flush();
  assert.equal(statusText(), "(said before)", "a redraw that changes nothing writes no status");

  // A reload keeps them, from storage, even at the main page's address.
  win = fakeWindow("");
  view = section(win, storage);
  assert.equal(chip("failed").getAttribute("aria-pressed"), "true");
  assert.equal(chip("running").getAttribute("aria-pressed"), "true");
  assert.equal($("#tasks-filter-sort").value, "oldest");
  assert.deepEqual(shownIds(view), [3, 2, 4]);
  assert.deepEqual(win.replaced, [], "opening the page leaves its address alone");

  // Another profile in the same browser keeps its own.
  win = fakeWindow("");
  view = section(win, storage, { profile: "home" });
  assert.equal(chip("failed").getAttribute("aria-pressed"), "false");
  assert.deepEqual(shownIds(view), [4, 2, 3, 1]);

  // Clear: every chip off and the first sort, in storage and the address too, keeping the
  // find bar's words; focus stays on Clear, which has nothing more to clear.
  win = fakeWindow("#tasks?q=build&is=failed&sort=oldest");
  view = section(win, storage);
  assert.deepEqual(shownIds(view), [2, 4], "the address wins over what storage kept");
  assert.deepEqual(JSON.parse(storage.map.get("proofkin-pane-filter:work:tasks")), { on: { is: ["failed"] }, sort: "oldest" },
    "and is kept, as it is what shows");
  $("#tasks-filter-clear").focus();
  await fire($("#tasks-filter-clear"), "click");
  assert.equal(chip("failed").getAttribute("aria-pressed"), "false");
  assert.equal($("#tasks-filter-sort").value, "newest");
  assert.deepEqual(shownIds(view), [4, 2, 3, 1]);
  assert.equal($("#tasks-filter-count").textContent, "4");
  assert.equal(win.location.hash, "#tasks?q=build");
  assert.equal(storage.map.has("proofkin-pane-filter:work:tasks"), false);
  assert.equal($("#tasks-filter-clear").getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement, $("#tasks-filter-clear"));
  win.flush();
  assert.equal(statusText(), "All 4 shown", "Clear is said");
  const drawn = view.drawn;
  await fire($("#tasks-filter-clear"), "click");
  assert.equal(view.drawn, drawn, "Clear with nothing to clear does nothing");

  // A shared link opened in the tab sets the filters; another page's address leaves them.
  win.go("#tasks?is=done&peer=carol");
  assert.equal(chip("done").getAttribute("aria-pressed"), "true");
  assert.equal(chip("carol").getAttribute("aria-pressed"), "true");
  assert.deepEqual(shownIds(view), []);
  win.flush();
  assert.equal(statusText(), "None of 4 shown. Clear shows them all.");
  win.go("#settings/agent");
  assert.equal(chip("done").getAttribute("aria-pressed"), "true", "another page's address changes nothing");
  win.go("#tasks?q=carol");
  assert.equal(chip("done").getAttribute("aria-pressed"), "true", "a link naming none of them leaves them");
  assert.equal(chip("carol").getAttribute("aria-pressed"), "true");
  // Back at the main page, the last chip off clears the address to the page itself.
  win = fakeWindow("");
  view = section(win, fakeStorage());
  await fire(chip("done"), "click");
  assert.equal(win.location.hash, "#tasks?is=done");
  await fire(chip("done"), "click");
  assert.deepEqual(win.replaced, ["#tasks?is=done", "#tasks"]);

  // Blocked storage: the toolbar works, and the address alone keeps its state.
  win = fakeWindow("");
  view = section(win, fakeStorage(true));
  await fire(chip("failed"), "click");
  assert.deepEqual(shownIds(view), [4, 2]);
  assert.equal(win.location.hash, "#tasks?is=failed");

  // The page's profile is in its <meta name="proofkin-profile">.
  const meta = document.createElement("meta");
  meta.setAttribute("name", "proofkin-profile");
  meta.setAttribute("content", "work");
  body.append(meta);
  assert.equal(F.paneFilterProfile(), "work");
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  assert.match(index, /<meta name="proofkin-profile" content="\{\{profile\}\}">/);
}

addressCases();
storageCases();
matchCases();
toolbarCases().then(() => console.log("ok: pane filter toolbar"), (err) => {
  console.error(err);
  process.exitCode = 1;
});
