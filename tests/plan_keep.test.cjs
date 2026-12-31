// The plan editor never loses work (#2671, ui/app/47-plan-keep.js), run in node: `node
// tests/plan_keep.test.cjs <section>` prints "ok: <section>", and without a section it runs them
// all. Each browser tab is a page of its own (tests/fake-page.cjs) with the plan editor from
// ui/index.html, app.js's own functions (tests/app-loader.cjs) and its wiring as the page wires
// it; the tabs share one fake localStorage, which tells the other tabs of each change as the
// browser's does (a storage event).
// - `reload`: the plan, the view it is edited in and Describe's fields come back when the
//   editor opens after a reload (at the page's address too, and Back and Forward between its
//   views keep them), and the address names only the editor and its view, never what it holds;
// - `tabs`: a second tab opens on the unsaved plan, an open tab takes up what another tab
//   changes instead of writing its older copy over it, and opening another plan asks before it
//   replaces the unsaved one;
// - `unsaved`: the footer says when there are unsaved changes, and the browser's question
//   before the tab closes is set only then; Run plan and Schedule… forget them once the plan
//   has started or been scheduled, and a run that fails keeps them, the page staying;
// - `discard`: leaving the editor's page with unsaved changes (its Back, the browser's Back or
//   another screen's address) asks "Discard your changes to the plan?" first, the page showing
//   meanwhile: Keep editing stays (goes back to the editor's history entry, leaving the screen's
//   own as it was), Discard puts the plan
//   back as it opened and forgets it; leaving with none asks nothing, and Escape does nothing.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice, statement } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
const tick = () => new Promise((resolve) => setImmediate(resolve));
/// Lets the pending events (storage, the view's observer, the questions' answers) run.
const settle = async () => {
  for (let i = 0; i < 6; i += 1) await tick();
};

const KEY = "p2pagents-plan-draft";
const PLAN = "core @w1:app verify=test Change src/export.rs: write the orders as CSV\n";
const EDITED = `${PLAN}docs @w2:app after=core Change docs/export.md: describe the CSV export\n`;
const OTHER = "other @w1:app Do something else\n";
const GOAL = "Export the orders as CSV, with docs";
const UNSAVED = "Unsaved changes to this plan, kept in this browser";
const DISCARD = "Discard your changes to the plan?";
const REPLACE = "Replace your unsaved plan?";

/// The browser profile's localStorage, shared by its tabs: each change is told to the other
/// open tabs, later, as a storage event. `writes` counts the changes.
function browserStorage() {
  return { items: new Map(), tabs: [], writes: 0, broken: false };
}

/// What `tab` sees of `shared` as its localStorage.
function tabStorage(shared, tab) {
  const change = (key, value) => {
    if (shared.broken) throw new Error("QuotaExceededError");
    const old = shared.items.has(key) ? shared.items.get(key) : null;
    if (old === value) return;
    if (value === null) shared.items.delete(key);
    else shared.items.set(key, value);
    shared.writes += 1;
    for (const other of shared.tabs) {
      if (other === tab || other.closed) continue;
      setImmediate(() => other.window.dispatch("storage", { key, oldValue: old, newValue: value }));
    }
  };
  return {
    getItem: (key) => (shared.items.has(key) ? shared.items.get(key) : null),
    setItem: (key, value) => change(key, String(value)),
    removeItem: (key) => change(key, null),
  };
}

/// The page's window: its listeners, by event type, and its address and history (`location`,
/// `history`), set by openTab.
function fakeWindow() {
  const listeners = {};
  return {
    listeners,
    addEventListener(type, fn) {
      (listeners[type] ??= new Set()).add(fn);
    },
    removeEventListener(type, fn) {
      listeners[type]?.delete(fn);
    },
    dispatch(type, event) {
      for (const fn of [...(listeners[type] ?? [])]) fn(event);
    },
    has: (type) => (listeners[type]?.size ?? 0) > 0,
  };
}

/// A new tab of the browser profile `shared` (or the page after a reload: a new page on the
/// same storage), with the plan editor's page (#plan/edit), opened and closed by its ways in and
/// by the page's address. The tab's parts: its page (`$`, `fire`), `sandbox`, `window`,
/// `location` and its history's addresses (`trail`), the requests it sends, the toasts it shows,
/// the questions it asks (`asked`, answered from `answers` in turn) and the schedules it opens.
function openTab(shared, { hash = "" } = {}) {
  // Each tab its own page.
  delete require.cache[require.resolve("./fake-page.cjs")];
  const page = require("./fake-page.cjs");
  const { Element, Node, document, body, $, fire, mount, newEvent } = page;
  mount(index, "section", 'class="plan-editor-page" id="plan-editor-page"');
  $("#plan-editor-page").hidden = true;
  mount(index, "dialog", 'id="schedule-dialog"');
  const make = (tag, id) => {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    body.append(node);
    return node;
  };
  make("textarea", "composer-input");
  make("button", "send-btn").append(document.createElement("span"));
  make("div", "plan-problems");
  const tab = { closed: false, requests: [], toasts: [], asked: [], answers: [], schedules: 0, replaced: [], fail: null };
  tab.window = fakeWindow();
  const hashOf = (url) => (url.includes("#") ? url.slice(url.indexOf("#")) : "");
  const entries = [{ hash, state: null }];
  let at = 0;
  const moved = (hash) => {
    tab.location.hash = hash;
    tab.window.dispatch("hashchange", {});
  };
  tab.location = {
    hash, pathname: "/", search: "",
    // The address replaced, its history entry's state gone, then hashchange, later.
    replace(hash) {
      tab.replaced.push(hash);
      entries[at] = { hash, state: null };
      this.hash = hash;
      setImmediate(() => tab.window.dispatch("hashchange", {}));
    },
  };
  // The history: pushState and replaceState change it at once, go() moves through it later,
  // with hashchange when the address changes, as the browser's does.
  tab.window.history = {
    get state() {
      return entries[at].state;
    },
    pushState(state, _, url) {
      entries.splice(at + 1, Infinity, { hash: hashOf(url), state });
      at += 1;
      tab.location.hash = hashOf(url);
    },
    replaceState(state, _, url) {
      entries[at] = { hash: hashOf(url), state };
      tab.location.hash = hashOf(url);
    },
    go(n) {
      setImmediate(() => {
        const was = tab.location.hash;
        at = Math.max(0, Math.min(entries.length - 1, at + n));
        if (entries[at].hash !== was) moved(entries[at].hash);
      });
    },
  };
  tab.window.location = tab.location;
  tab.trail = () => entries.map((e, i) => `${i === at ? "*" : ""}${e.hash}`);
  // A link: the address changes, with an entry of its own, then hashchange.
  tab.go = (hash) => {
    entries.splice(at + 1, Infinity, { hash, state: null });
    at += 1;
    moved(hash);
  };
  // The browser's Back.
  tab.back = () => tab.window.history.go(-1);
  // Calls back, later, when an observed attribute changes, as the browser's does.
  class MutationObserver {
    constructor(callback) {
      this.callback = callback;
    }
    observe(node, { attributeFilter }) {
      const set = node.setAttribute.bind(node);
      node.setAttribute = (key, value) => {
        set(key, value);
        if (attributeFilter.includes(key)) queueMicrotask(() => this.callback([{ attributeName: key }], this));
      };
    }
  }
  const sandbox = loadApp({
    document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, MutationObserver,
    Event: function Event(type, init) {
      return Object.assign(newEvent(type), init);
    },
    window: tab.window, location: tab.location, localStorage: tabStorage(shared, tab),
    state: { mode: "plan", playbook: null, tasks: [] }, chat: { active: "new" }, composerBusy: false, authLost: false,
    developState: { editing: null }, syncEditorKind() {},
  }, statement("let editorTimer"), statement("let scheduleEditing"),
  // The page's wiring of the editor: the plan back to the message box as it closes, Run plan
  // and Schedule….
  slice("// However the editor's page closes", '  for (const id of ["#add-dialog"'));
  Object.assign(sandbox, {
    api: async (url, options = {}) => {
      const request = { at: `${options.method ?? "GET"} ${url}`, body: options.body ? JSON.parse(options.body) : null };
      tab.requests.push(request);
      if (tab.fail) throw new Error(tab.fail);
      if (url === "/api/schedules") return { schedules: [{ name: request.body.name }] };
      return { plan: 7, steps: { core: 1, docs: 2 } };
    },
    toast: (text, kind) => tab.toasts.push(kind ? `${kind}: ${text}` : text),
    confirmDialog: async (question) => {
      tab.asked.push(question.title);
      assert.ok(tab.answers.length, `no answer for the question ${question.title}`);
      return tab.answers.shift();
    },
    checkPlan: async () => true,
    renderTaskOptions() {}, updateComposer() {}, renderPalette() {}, renderPlanExplain() {}, schedulePlanCheck() {},
    showPlanHint() {}, showPlanDraftQuestions() {}, syncEditorModels() {}, renderSchedules() {},
    planLayer: () => null, planSuggestions: () => null, PLAN_SUGGEST_SOURCES: {},
    openScheduleDialog: () => {
      tab.schedules += 1;
    },
    whenFromPicker: () => "every 1d",
    taskGroupsReveal() {},
    editorTrack: { sync() {}, ready: () => true }, planTrack: { ready: () => true },
    // The builder as ui/plan-builder.js has it, for what the editor's keeping uses: the view
    // it shows is the editor body's data-view; the one it opens on is always the Builder here,
    // so a view that comes back came back from what was kept.
    planBuilder: {
      reset() {}, ready: () => true, load() {}, view: () => "builder",
      active: () => $("#plan-editor-body").dataset.view === "builder",
      setView: (view) => {
        $("#plan-editor-body").dataset.view = view;
        sandbox.planEditorViewShown(view);
      },
    },
  });
  sandbox.initPlanEditorPage();
  sandbox.initPlanDraftKeep();
  Object.assign(tab, { page, $, fire, document, sandbox });
  shared.tabs.push(tab);
  return tab;
}

/// The tab's plan editor, as the owner sees and uses it.
function editorOf(tab) {
  const { $, fire } = tab;
  return {
    get text() {
      return $("#plan-editor-text").value;
    },
    get view() {
      return $("#plan-editor-body").dataset.view;
    },
    get goal() {
      return $("#plan-draft-goal").value;
    },
    get open() {
      return !$("#plan-editor-page").hidden;
    },
    get unsaved() {
      return $("#plan-editor-unsaved").textContent;
    },
    // Typed in the plan (any view's edit ends in the text box's input).
    type: (text) => {
      $("#plan-editor-text").value = text;
      return fire($("#plan-editor-text"), "input");
    },
    describe: (goal) => {
      $("#plan-draft-goal").value = goal;
      return fire($("#plan-draft-goal"), "input");
    },
    show: (view) => tab.sandbox.planBuilder.setView(view),
    start: (plan) => {
      $("#composer-input").value = plan;
      tab.sandbox.openPlanEditor();
    },
  };
}

/// The kept draft, as the storage holds it.
const kept = (shared) => JSON.parse(shared.items.get(KEY) ?? "null");

/// Whether the browser asks before the tab closes or reloads, and that its question does ask.
function asksBeforeUnload(tab) {
  if (!tab.window.has("beforeunload")) return false;
  const event = { preventDefault() {
    this.defaultPrevented = true;
  } };
  tab.window.dispatch("beforeunload", event);
  assert.deepEqual([event.defaultPrevented, event.returnValue], [true, ""]);
  return true;
}

// ---------- a reload ----------
async function reloadCases() {
  const shared = browserStorage();
  const first = openTab(shared);
  const editor = editorOf(first);

  // The plan opens in the Builder, nothing changed: nothing unsaved.
  editor.start(PLAN);
  await settle();
  assert.deepEqual([editor.text, editor.view, editor.unsaved], [PLAN, "builder", ""]);

  // The owner changes the plan in Text, writes a goal in Describe and stays there: all of it is
  // kept in the browser, measured against the plan as it opened, and none of it in the address.
  editor.show("text");
  await editor.type(EDITED);
  editor.show("describe");
  await editor.describe(GOAL);
  await settle();
  assert.deepEqual(kept(shared), {
    text: EDITED, view: "describe", describe: { goal: GOAL, note: "", issue: "" },
    base: { text: PLAN, describe: { goal: "", note: "", issue: "" } },
  });
  assert.equal(editor.unsaved, UNSAVED);
  // The address names the editor and the view it shows, never what it holds.
  assert.deepEqual([first.location.hash, first.replaced], ["#plan/edit/describe", []]);
  assert.ok(first.trail().every((h) => !/export|CSV/.test(h)), first.trail().join(" "));

  // Reloaded elsewhere: the page starts again with an empty message box, and the editor opens
  // on what was kept: the plan, Describe with its goal, still unsaved against the plan as it
  // first opened.
  first.closed = true;
  const reloaded = openTab(shared);
  const again = editorOf(reloaded);
  assert.equal(reloaded.$("#composer-input").value, "");
  again.start("");
  await settle();
  assert.deepEqual([again.text, again.view, again.goal, again.unsaved], [EDITED, "describe", GOAL, UNSAVED]);
  assert.equal(reloaded.$("#composer-input").value, EDITED);
  assert.deepEqual(reloaded.asked, []);
  assert.ok(asksBeforeUnload(reloaded));

  // Reloaded at #plan/edit: the page's address opens the editor on what was kept, on its view,
  // which the address then names, the main page under it in the history.
  reloaded.closed = true;
  const routed = openTab(shared, { hash: "#plan/edit" });
  await settle();
  const page = editorOf(routed);
  assert.deepEqual([page.open, page.text, page.view, page.goal, page.unsaved], [true, EDITED, "describe", GOAL, UNSAVED]);
  assert.deepEqual(routed.trail(), ["", "*#plan/edit/describe"]);
  assert.equal(routed.document.activeElement, routed.$("#plan-editor-h"));

  // The browser's Back and Forward between its views keep it, unasked.
  page.show("text");
  routed.back();
  await settle();
  routed.window.history.go(1);
  await settle();
  assert.deepEqual([page.open, page.text, page.view, page.goal, routed.asked], [true, EDITED, "text", GOAL, []]);

  // Reloaded at a view's address: the address's view, with the kept plan.
  routed.closed = true;
  const atText = openTab(shared, { hash: "#plan/edit/graph" });
  await settle();
  const graph = editorOf(atText);
  assert.deepEqual([graph.open, graph.text, graph.view, graph.goal, graph.unsaved], [true, EDITED, "graph", GOAL, UNSAVED]);
  assert.deepEqual(atText.trail(), ["", "*#plan/edit/graph"]);
}

// ---------- tabs ----------
async function tabsCases() {
  const shared = browserStorage();
  const one = openTab(shared);
  const a = editorOf(one);
  a.start(PLAN);
  await a.type(EDITED);
  await settle();

  // A second tab opens the editor on the unsaved plan, unsaved there too, asking nothing.
  const two = openTab(shared);
  const b = editorOf(two);
  b.start("");
  await settle();
  assert.deepEqual([b.text, b.unsaved, two.asked], [EDITED, UNSAVED, []]);

  // What one tab changes, the other takes up, Describe's fields and the view too, and doesn't
  // write its older copy over it: the tabs settle on one plan, and stop writing.
  const more = `${EDITED}review after docs #qa:app Review the change\n`;
  await b.type(more);
  b.show("text");
  await settle();
  assert.deepEqual([a.text, a.view, a.unsaved], [more, "text", UNSAVED]);
  await a.describe(GOAL);
  await settle();
  assert.equal(b.goal, GOAL);
  assert.deepEqual([kept(shared).text, kept(shared).describe.goal], [more, GOAL]);
  const writes = shared.writes;
  await settle();
  assert.equal(shared.writes, writes);

  // A third tab opens another plan (a playbook, a plan typed in its message box) while the
  // unsaved one is kept: it asks before replacing it. Keep unsaved plan puts it in the editor.
  const three = openTab(shared);
  const c = editorOf(three);
  three.answers.push(false);
  c.start(OTHER);
  await settle();
  assert.deepEqual(three.asked, [REPLACE]);
  assert.deepEqual([c.text, c.goal, c.unsaved], [more, GOAL, UNSAVED]);
  assert.equal(kept(shared).text, more);

  // A fourth one, the same, but Replace unsaved plan: it edits the other plan, which the other
  // tabs take up too, with nothing unsaved; nothing asks before those tabs close.
  const four = openTab(shared);
  const d = editorOf(four);
  four.answers.push(true);
  d.start(OTHER);
  await settle();
  assert.deepEqual(four.asked, [REPLACE]);
  assert.deepEqual([d.text, d.unsaved], [OTHER, ""]);
  for (const editor of [a, b, c]) assert.deepEqual([editor.text, editor.goal, editor.unsaved], [OTHER, "", ""]);
  assert.equal(asksBeforeUnload(one), false);
}

// ---------- the unsaved line, the browser's question, and run or scheduled ----------
async function unsavedCases() {
  const shared = browserStorage();
  const tab = openTab(shared);
  const editor = editorOf(tab);
  const { $ } = tab;

  // Opened, nothing changed: no line, and the tab closes without a question.
  editor.start(PLAN);
  await settle();
  assert.deepEqual([editor.unsaved, asksBeforeUnload(tab)], ["", false]);
  // Changed: the footer says so, and the browser asks before the tab closes or reloads.
  await editor.type(EDITED);
  assert.deepEqual([editor.unsaved, asksBeforeUnload(tab)], [UNSAVED, true]);
  assert.equal($("#plan-editor-unsaved").getAttribute("role"), "status");
  // Changed back to the plan as it opened: nothing is unsaved any more.
  await editor.type(PLAN);
  assert.deepEqual([editor.unsaved, asksBeforeUnload(tab)], ["", false]);

  // Run plan, failing: the page stays, saying so, asking nothing, and the plan stays kept,
  // unsaved.
  await editor.type(EDITED);
  tab.fail = "the agent is restarting";
  $("#plan-editor-run").click();
  await settle();
  assert.deepEqual([editor.open, tab.asked], [true, []]);
  assert.equal($("#plan-editor-error").textContent, "The plan didn't start: the message that showed says why.");
  assert.equal(tab.requests.at(-1).at, "POST /api/plans");
  assert.equal(kept(shared).text, EDITED);
  assert.deepEqual([editor.text, editor.unsaved], [EDITED, UNSAVED]);
  // Run again: once the plan has started, nothing is kept or unsaved.
  tab.fail = null;
  $("#plan-editor-run").click();
  await settle();
  assert.equal(editor.open, false);
  assert.deepEqual(tab.requests.at(-1), { at: "POST /api/plans", body: { text: EDITED.trim() } });
  assert.equal(tab.toasts.at(-1), "Plan started: 2 steps");
  assert.equal(kept(shared), null);
  assert.equal(asksBeforeUnload(tab), false);
  editor.start($("#composer-input").value);
  await settle();
  assert.deepEqual([editor.text, editor.unsaved, tab.asked], ["", "", []]);
  $("#plan-editor-close").click();
  await settle();

  // Schedule…: the editor closes for the schedule, asking nothing, the plan kept until the
  // schedule is saved; then nothing is.
  editor.start(PLAN);
  await editor.type(EDITED);
  $("#plan-editor-schedule").click();
  await settle();
  assert.deepEqual([editor.open, tab.schedules, tab.asked], [false, 1, []]);
  assert.equal(kept(shared).text, EDITED);
  $("#schedule-name").value = "nightly";
  await tab.sandbox.submitSchedule({ preventDefault() {} });
  assert.deepEqual(tab.requests.at(-1), {
    at: "POST /api/schedules", body: { name: "nightly", when: "every 1d", plan: EDITED, source: "" },
  });
  assert.equal(kept(shared), null);

  // A browser that keeps nothing (storage full or refused): the line says the changes are
  // unsaved, without saying they are kept.
  shared.broken = true;
  editor.start(PLAN);
  await editor.type(EDITED);
  assert.deepEqual([editor.unsaved, asksBeforeUnload(tab)], ["Unsaved changes to this plan", true]);
}

// ---------- leaving with unsaved changes ----------
async function discardCases() {
  const shared = browserStorage();
  const tab = openTab(shared);
  const editor = editorOf(tab);
  const { $, fire } = tab;
  editor.start(PLAN);
  await editor.type(EDITED);
  await editor.describe(GOAL);

  // Done asks first; Keep editing stays, the plan focused.
  tab.answers.push(false);
  $("#plan-editor-close").click();
  await settle();
  assert.deepEqual(tab.asked, [DISCARD]);
  assert.deepEqual([editor.open, editor.text, editor.goal], [true, EDITED, GOAL]);
  assert.equal(tab.document.activeElement, $("#plan-editor-text"));
  // Escape does nothing on the page: it stays open and asks nothing.
  await fire($("#plan-editor-page"), "keydown", { key: "Escape" });
  await settle();
  assert.deepEqual(tab.asked, [DISCARD]);
  assert.deepEqual([editor.open, editor.text], [true, EDITED]);

  // Discard changes: the editor closes, the plan back as it opened in the message box, Describe
  // emptied, and nothing kept or asked before the tab closes.
  tab.answers.push(true);
  $("#plan-editor-close").click();
  await settle();
  assert.equal(tab.asked.length, 2);
  assert.deepEqual([editor.open, editor.text, editor.goal], [false, PLAN, ""]);
  assert.equal($("#composer-input").value, PLAN);
  assert.equal(kept(shared), null);
  assert.equal(asksBeforeUnload(tab), false);

  // Nothing changed: Back leaves at once, and Escape does nothing.
  editor.start(PLAN);
  $("#plan-editor-close").click();
  await settle();
  assert.equal(editor.open, false);
  editor.start(PLAN);
  await fire($("#plan-editor-page"), "keydown", { key: "Escape" });
  await settle();
  assert.deepEqual([editor.open, tab.asked.length, editor.unsaved, asksBeforeUnload(tab)], [true, 2, "", false]);

  // The browser's Back, or a link to another screen, with unsaved changes asks, the page
  // showing meanwhile; Keep editing goes forward again to the editor's entry, with the changes,
  // the one Back went to left as it was.
  const routed = openTab(shared);
  const page = editorOf(routed);
  routed.$("#composer-input").value = PLAN;
  routed.go("#plan/edit/text");
  await settle();
  await page.type(EDITED);
  routed.answers.push(false);
  routed.back();
  await settle();
  assert.deepEqual(routed.asked, [DISCARD]);
  assert.deepEqual(routed.replaced, []);
  assert.deepEqual(routed.trail(), ["", "", "*#plan/edit/text"]);
  assert.deepEqual([routed.location.hash, page.open, page.text, page.unsaved], ["#plan/edit/text", true, EDITED, UNSAVED]);
  // While it asks, the page stays.
  let answer;
  routed.sandbox.confirmDialog = (question) => {
    routed.asked.push(question.title);
    return new Promise((resolve) => (answer = resolve));
  };
  routed.go("#runs");
  await settle();
  assert.deepEqual([routed.asked.length, page.open, routed.$("#plan-editor-text").value], [2, true, EDITED]);
  // Discard changes: it goes there, the plan back as it opened.
  answer(true);
  await settle();
  assert.deepEqual(routed.asked, [DISCARD, DISCARD]);
  assert.deepEqual([routed.location.hash, page.open, routed.$("#composer-input").value], ["#runs", false, PLAN]);
  assert.equal(kept(shared), null);
  assert.equal(asksBeforeUnload(routed), false);
  // With nothing changed, Back asks nothing.
  routed.go("#plan/edit");
  await settle();
  assert.equal(page.open, true);
  routed.back();
  await settle();
  assert.deepEqual([page.open, routed.asked.length, routed.replaced.length], [false, 2, 0]);

  // Opened from another screen (a Settings page): Back and Keep editing leave that screen's
  // entry as it was, so a second Back and Discard go back to it, and Forward to the editor.
  const deep = openTab(shared, { hash: "#settings/agents" });
  const there = editorOf(deep);
  there.start(PLAN);
  await settle();
  await there.type(EDITED);
  deep.answers.push(false);
  deep.back();
  await settle();
  assert.deepEqual(deep.asked, [DISCARD]);
  assert.deepEqual(deep.trail(), ["#settings/agents", "*#plan/edit/builder"]);
  assert.deepEqual([there.open, there.text], [true, EDITED]);
  deep.answers.push(true);
  deep.back();
  await settle();
  assert.deepEqual(deep.asked, [DISCARD, DISCARD]);
  assert.deepEqual(deep.trail(), ["*#settings/agents", "#plan/edit/builder"]);
  assert.deepEqual([deep.location.hash, there.open, deep.$("#composer-input").value], ["#settings/agents", false, PLAN]);
  deep.window.history.go(1);
  await settle();
  assert.deepEqual([deep.location.hash, there.open, there.text], ["#plan/edit/builder", true, PLAN]);
  assert.deepEqual(deep.replaced, []);

  // A link away, then Keep editing: Back to the editor's entry, the link's left after it.
  await there.type(EDITED);
  deep.answers.push(false);
  deep.go("#runs");
  await settle();
  assert.deepEqual(deep.trail(), ["#settings/agents", "*#plan/edit/builder", "#runs"]);
  assert.deepEqual([there.open, there.text], [true, EDITED]);
}

const sections = { reload: reloadCases, tabs: tabsCases, unsaved: unsavedCases, discard: discardCases };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
(async () => {
  for (const name of chosen) {
    assert.ok(sections[name], `say which section to run: ${Object.keys(sections).join(", ")}`);
    await sections[name]();
    console.log(`ok: ${name}`);
  }
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
