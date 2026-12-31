// Cases for the plan editor's page (ui/app/46-plan-editor-page.js, #2671), run by tests/ui.rs
// one section at a time in node: the page from ui/index.html on the small fake page of
// tests/fake-page.cjs, with app.js's own functions (tests/app-loader.cjs) and its wiring of the
// ways in, in a window whose address and history a fake keeps as the browser does (going back
// or forward fires hashchange, after the call). Each prints "ok: <section>".
// - `routes`: what each address asks for, and that the Tasks pane's find and filters leave the
//   page's addresses alone;
// - `ways`: Open editor and Draft with a model… open the page, in place of the main page, on its
//   own address, saying what it edits, its heading focused; an address alone opens it too, the
//   main page going under it in the history;
// - `history`: each view chosen gets its address, the browser's Back and Forward go through
//   them and Back from the first leaves the page; the page's Back leaves it at once from any
//   view, the plan going back to the message box and the focus to what opened it;
// - `run`: Run plan leaves the page as its Back does, and Tasks shows the started plan's card,
//   expanded and in view, once its steps have come.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");
const { Element, Node, document, body, $, fire, mount, newEvent } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const PLAN = "core @w1:app Add the CSV export\n";
/// Lets the history's traversals and the page's timers run.
const wait = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));
/// A value from the page's realm as plain data, to compare with this one's.
const plain = (value) => JSON.parse(JSON.stringify(value));

/// A window at `hash`: its address, and a history of entries ({ hash, state }) that pushState and
/// replaceState change at once and go() moves through later, firing hashchange when the hash
/// changes, as the browser does.
function fakeWindow(hash = "") {
  const listeners = [];
  const win = {
    location: { hash, pathname: "/", search: "" },
    entries: [{ hash, state: null }],
    at: 0,
    phone: false,
    history: {
      get state() {
        return win.entries[win.at].state;
      },
      pushState(state, _, url) {
        win.entries.splice(win.at + 1, Infinity, { hash: hashOf(url), state });
        win.at += 1;
        win.location.hash = hashOf(url);
      },
      replaceState(state, _, url) {
        win.entries[win.at] = { hash: hashOf(url), state };
        win.location.hash = hashOf(url);
      },
      go(n) {
        setTimeout(() => {
          const was = win.location.hash;
          win.at = Math.max(0, Math.min(win.entries.length - 1, win.at + n));
          win.location.hash = win.entries[win.at].hash;
          if (win.location.hash !== was) for (const fn of listeners) fn();
        });
      },
      back() {
        this.go(-1);
      },
      forward() {
        this.go(1);
      },
    },
    addEventListener(type, fn) {
      if (type === "hashchange") listeners.push(fn);
    },
    matchMedia: () => ({ matches: win.phone }),
    /// The history's addresses, the one shown marked with a *.
    trail: () => win.entries.map((e, i) => `${i === win.at ? "*" : ""}${e.hash}`),
  };
  return win;
}
const hashOf = (url) => (url.includes("#") ? url.slice(url.indexOf("#")) : "");

/// The page: the main page (.layout, with the message box and its Open editor and Draft with a
/// model…) and the plan editor's page from ui/index.html, app.js's wiring of them, in window
/// `win`; `fakes` replaces more of app.js's functions.
function page(win, fakes = {}) {
  body.replaceChildren();
  document.activeElement = body;
  const layout = document.createElement("div");
  layout.setAttribute("class", "layout");
  for (const [tag, id] of [["textarea", "composer-input"], ["button", "plan-expand"], ["button", "plan-draft-open"]]) {
    const node = document.createElement(tag);
    node.setAttribute("id", id);
    layout.append(node);
  }
  body.append(layout);
  mount(index, "section", 'class="plan-editor-page" id="plan-editor-page"');
  const seen = { views: [], layouts: [], revealed: [], checked: 0 };
  let last = "builder";
  const sandbox = loadApp({
    document, Node, HTMLElement: Element, console, setTimeout, clearTimeout, URLSearchParams, window: win,
    Event: function Event(type) {
      return newEvent(type);
    },
    state: { mode: "plan", playbook: null, tasks: [] }, composerBusy: false, authLost: false,
    developState: { editing: null },
    mdPreview: { describe() {} },
    editorTrack: { sync() {}, ready: () => true },
    // The editor's views (ui/plan-builder.js): the one shown, the last one plans were edited in
    // kept for next time, and the page told, as its setView does.
    planBuilder: {
      view: () => last,
      reset() {},
      ready: () => true,
      setView(view) {
        seen.views.push(view);
        $("#plan-editor-body").dataset.view = view;
        sandbox.planEditorViewShown(view);
        if (view !== "describe") last = view;
        for (const b of $("#plan-view").querySelectorAll("[data-view]")) b.setAttribute("aria-checked", String(b.dataset.view === view));
      },
    },
    // ui/layout.js's panes: Tasks collapsed behind the conversation maximized, on a phone the
    // conversation's tab shown.
    paneLayout: { right: { collapsed: true }, maximized: "main", tab: "main" },
  }, slice('$("#plan-expand").addEventListener("click"', '$("#plan-from-issue")'),
  slice("// However the editor's page closes", "// Schedule… leaves the page"));
  Object.assign(sandbox, {
    syncEditorModels() {}, syncEditorKind() {}, showPlanDescribe() {},
    renderPlanExplain() {},
    schedulePlanCheck: () => (seen.checked += 1),
    layoutToggle: (l, pane) => ({ ...l, [pane]: { collapsed: false } }),
    layoutMaximize: (l) => ({ ...l, maximized: null }),
    layoutTab: (l, tab) => ({ ...l, tab }),
    setLayout(next) {
      seen.layouts.push(plain(next));
      sandbox.paneLayout = next;
    },
    taskGroupsReveal: (key) => seen.revealed.push(key),
    ...fakes,
  });
  sandbox.initPlanEditorPage();
  return { sandbox, seen, layout, editor: $("#plan-editor-page") };
}

// ---------- the addresses ----------
async function routesCases() {
  const { sandbox } = page(fakeWindow());
  const route = (hash) => plain(sandbox.planEditorRoute(hash));
  // Each view's address, and the page's alone, whose view is the one used last; any other
  // address is another page's.
  for (const view of ["builder", "text", "describe", "graph"]) assert.deepEqual(route(`#plan/edit/${view}`), { view });
  assert.deepEqual(route("#plan/edit"), { view: null });
  assert.deepEqual(route("#plan/edit/"), { view: null });
  assert.deepEqual(route("#plan/edit/nope"), { view: null });
  for (const other of ["", "#", "#plan-41", "#plan", "#plan/editor", "#settings", "#tasks?q=csv"]) assert.equal(route(other), null, other);

  // The Tasks pane's find and filters write their own parameters in the main page's address:
  // the editor's they leave alone, as they do Settings'.
  vm.runInContext(fs.readFileSync(path.join(ui, "pane-filter.js"), "utf8"), sandbox, { filename: "pane-filter.js" });
  for (const hash of ["#plan/edit/text", "#plan/edit"]) {
    assert.equal(sandbox.paneFilterElsewhere(hash), true, hash);
    assert.equal(sandbox.paneFilterBase(hash, "tasks"), null, hash);
  }
  assert.equal(sandbox.paneFilterElsewhere("#plan-41"), false);
}

// ---------- the ways in ----------
async function waysCases() {
  // Open editor: the page shows in place of the main page, on the view used last, its address
  // added to the history after the main page's; its heading says what it edits, and has the
  // focus.
  let win = fakeWindow();
  let p = page(win);
  $("#composer-input").value = PLAN;
  const expand = $("#plan-expand");
  expand.focus();
  await fire(expand, "click");
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [false, true]);
  assert.deepEqual(win.trail(), ["", "*#plan/edit/builder"]);
  assert.deepEqual(plain(win.history.state), { planEditor: 1 });
  assert.equal($("#plan-editor-text").value, PLAN);
  assert.equal($("#plan-editor-h").textContent, "New plan");
  assert.equal($("#plan-editor-what").textContent,
    "The plan in the message box. Run plan starts it and shows it in Tasks; leaving with unsaved changes asks first.");
  assert.equal(document.activeElement, $("#plan-editor-h"));
  assert.equal($("#plan-editor-h").getAttribute("tabindex"), "-1");
  assert.equal($("#plan-editor-close").textContent, "Back to the conversation");
  assert.equal(p.editor.getAttribute("aria-labelledby"), "plan-editor-h");
  // The controls it had as a dialog are all there.
  for (const id of ["plan-view", "plan-editor-body", "plan-editor-text", "plan-describe", "plan-editor-run", "plan-editor-schedule"]) {
    assert.ok(p.editor.querySelector(`#${id}`), id);
  }

  // Draft with a model…: the page on Describe, at its address.
  win = fakeWindow();
  p = page(win);
  const draft = $("#plan-draft-open");
  draft.focus();
  await fire(draft, "click");
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [false, true]);
  assert.deepEqual(win.trail(), ["", "*#plan/edit/describe"]);
  assert.equal($("#plan-editor-body").dataset.view, "describe");
  assert.equal(document.activeElement, $("#plan-editor-h"));

  // An address alone (a link, a bookmark, a reload): the page opens on that view, with the
  // message box's plan, the main page under it in the history, so Back leaves it there.
  win = fakeWindow("#plan/edit/text");
  win.entries[0].state = null;
  p = page(win, {});
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [false, true]);
  assert.deepEqual(win.trail(), ["", "*#plan/edit/text"]);
  assert.equal($("#plan-editor-body").dataset.view, "text");
  assert.equal(document.activeElement, $("#plan-editor-h"));
  win.history.back();
  await wait();
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [true, false]);
  assert.deepEqual(win.trail(), ["*", "#plan/edit/text"]);

  // The page's own address names no view, or one it doesn't have: the view used last, which
  // the address then names.
  for (const hash of ["#plan/edit", "#plan/edit/nope"]) {
    win = fakeWindow(hash);
    p = page(win);
    assert.equal(p.editor.hidden, false, hash);
    assert.deepEqual(win.trail(), ["", "*#plan/edit/builder"], hash);
  }

  // Reloaded on a view the page went to (the history keeps its entries): it opens there, and
  // the entries stay as they were.
  win = fakeWindow("#plan/edit/graph");
  win.entries = [{ hash: "", state: null }, { hash: "#plan/edit/text", state: { planEditor: 1 } }, { hash: "#plan/edit/graph", state: { planEditor: 2 } }];
  win.at = 2;
  p = page(win);
  assert.equal($("#plan-editor-body").dataset.view, "graph");
  assert.deepEqual(win.trail(), ["", "#plan/edit/text", "*#plan/edit/graph"]);
  $("#plan-editor-close").click();
  await wait();
  assert.deepEqual(win.trail(), ["*", "#plan/edit/text", "#plan/edit/graph"], "its Back goes back through them all");
}

// ---------- Back and Forward ----------
async function historyCases() {
  const win = fakeWindow();
  const p = page(win);
  $("#composer-input").value = PLAN;
  const expand = $("#plan-expand");
  expand.focus();
  await fire(expand, "click");
  const views = () => [...$("#plan-view").querySelectorAll("[data-view]")];
  const chosen = () => views().find((b) => b.getAttribute("aria-checked") === "true");

  // Text, then Graph: each view gets an entry in the history.
  p.sandbox.planBuilder.setView("text");
  p.sandbox.planBuilder.setView("graph");
  assert.deepEqual(win.trail(), ["", "#plan/edit/builder", "#plan/edit/text", "*#plan/edit/graph"]);
  assert.deepEqual(plain(win.history.state), { planEditor: 3 });
  // Choosing the view shown adds none.
  p.sandbox.planBuilder.setView("graph");
  assert.equal(win.entries.length, 4);

  // The browser's Back: the view before, its choice focused, the page still open.
  win.history.back();
  await wait();
  assert.equal($("#plan-editor-body").dataset.view, "text");
  assert.equal(p.editor.hidden, false);
  assert.equal(document.activeElement, chosen());
  assert.equal(chosen().dataset.view, "text");
  assert.equal(win.entries.length, 4, "going back adds no entry");
  // Forward: Graph again.
  win.history.forward();
  await wait();
  assert.equal($("#plan-editor-body").dataset.view, "graph");
  assert.deepEqual(win.trail(), ["", "#plan/edit/builder", "#plan/edit/text", "*#plan/edit/graph"]);

  // Back to the first view, then Back again: the page closes, the plan, as edited, back in the
  // message box, the focus on Open editor; Forward opens it again.
  $("#plan-editor-text").value = `${PLAN}docs @w2:app Write the docs\n`;
  win.history.go(-2);
  await wait();
  assert.equal($("#plan-editor-body").dataset.view, "builder");
  win.history.back();
  await wait();
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [true, false]);
  assert.equal($("#composer-input").value, `${PLAN}docs @w2:app Write the docs\n`);
  assert.equal(document.activeElement, expand);
  assert.equal(p.seen.checked, 1, "the message box checks the plan it got back");
  win.history.forward();
  await wait();
  assert.equal(p.editor.hidden, false);
  assert.equal($("#plan-editor-body").dataset.view, "builder");

  // The page's Back, from the third view it showed: it leaves at once, through all its
  // entries, to the main page; Forward still has them.
  p.sandbox.planBuilder.setView("text");
  p.sandbox.planBuilder.setView("describe");
  assert.deepEqual(win.trail(), ["", "#plan/edit/builder", "#plan/edit/text", "*#plan/edit/describe"]);
  $("#plan-editor-close").click();
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [true, false], "it closes before the history moves");
  await wait();
  assert.deepEqual(win.trail(), ["*", "#plan/edit/builder", "#plan/edit/text", "#plan/edit/describe"]);
  assert.equal(p.editor.hidden, true);
  assert.equal(document.activeElement, expand);

  // Another page's address while the page shows (a link to Settings): the page closes.
  await fire(expand, "click");
  assert.equal(p.editor.hidden, false);
  win.history.pushState(null, "", "#settings");
  win.history.back();
  await wait();
  win.history.forward();
  await wait();
  assert.equal(p.editor.hidden, true);
}

// ---------- Run plan ----------
async function runCases() {
  const win = fakeWindow();
  win.phone = true;
  let sent = 0;
  const p = page(win, {
    // The message box's Send (ui/app/65-composer.js): the plan starts, and leaves the box.
    submitComposer: async () => {
      sent += 1;
      $("#composer-input").value = "";
      return { plan: 12, steps: { core: 1 } };
    },
  });
  $("#composer-input").value = PLAN;
  await fire($("#plan-expand"), "click");
  p.sandbox.planBuilder.setView("text");
  const run = $("#plan-editor-run");
  await fire(run, "click");
  assert.equal(sent, 1);
  // The page leaves as its Back does: the history goes back to the main page.
  assert.deepEqual([p.editor.hidden, p.layout.hidden], [true, false]);
  assert.equal($("#composer-input").value, "");
  assert.equal($("#plan-editor-text").value, "");
  await wait();
  assert.deepEqual(win.trail(), ["*", "#plan/edit/builder", "#plan/edit/text"]);
  // Tasks shows: expanded, the conversation no longer maximized, its tab chosen on a phone.
  assert.deepEqual(p.seen.layouts, [{ right: { collapsed: false }, maximized: null, tab: "right" }]);
  // The plan's card is revealed once its steps come.
  assert.deepEqual(p.seen.revealed, []);
  p.sandbox.state.tasks.push({ id: 1, plan: 12 });
  await wait(300);
  assert.deepEqual(p.seen.revealed, ["plan:12"]);

  // A plan that doesn't start: the page stays, saying so, its Run focused.
  p.sandbox.submitComposer = async () => null;
  $("#composer-input").value = PLAN;
  await fire($("#plan-expand"), "click");
  await fire(run, "click");
  assert.equal(p.editor.hidden, false);
  assert.equal($("#plan-editor-error").textContent, "The plan didn't start: the message that showed says why.");
  assert.equal(document.activeElement, run);
  assert.deepEqual([run.disabled, run.textContent], [false, "Run plan"]);
}

const sections = { routes: routesCases, ways: waysCases, history: historyCases, run: runCases };
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
sections[section]().then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
