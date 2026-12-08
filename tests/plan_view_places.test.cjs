// Cases for the places that draw the plan view (ui/plan-graph.js, #1399), run by tests/ui.rs one
// section at a time in node: each place's own code (app.js's parts, loaded through
// tests/app-loader.cjs, and ui/plan-builder.js) with the plan view's scripts, on the small fake
// page of tests/fake-page.cjs, in the parts of ui/index.html they draw in. Each prints
// "ok: <section>".
// - `editor`: the plan editor's Graph tab draws the plan view from the plan's text, again as the
//   text changes, with no status; its keys work as before;
// - `dialog`: a plan card's View graph opens the running plan's view, with its summary strip
//   and its Graph, Timeline and Table tabs, in a dialog that uses the window (up to about
//   1400 px wide and as tall as a dialog may be, the box of the view shown filling it and
//   scrolling in itself); its keys work as before, and another plan in its place starts with
//   its parts as the layout opens them;
// - `live`: View graph is drawn again as the run changes, its cards, strip, Timeline and table
//   alike, keeping the view chosen, the parts opened and the focus;
// - `playbook`: a playbook's View graph draws the plan view of its plan, with no status;
// - `run`: an evidence run's report draws the plan view of its steps, with how each ended.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const root = path.join(__dirname, "..");
const ui = path.join(root, "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------

/// What the agent answers the page's requests with: the cases set it.
let answer = (url) => assert.fail(`no request was expected: ${url}`);
/// The steps Enter on View graph showed in Tasks, by their tasks.
const shownSteps = [];
/// An event as the page's code makes one (the plan editor's text says it changed).
class Event {
  constructor(type, init = {}) {
    this.type = type;
    this.bubbles = Boolean(init.bubbles);
    this.defaultPrevented = false;
  }
  preventDefault() {
    this.defaultPrevented = true;
  }
  stopPropagation() {
    this.stopped = true;
  }
}
const stored = new Map();
const sandbox = Object.assign(loadApp({}, statement("let graphShown"), statement("let playbooks"), statement("const playbookPicker")), {
  document, Node, Event, HTMLElement: Element, CSS: { escape: (s) => s }, setTimeout, clearTimeout, console,
  localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, String(value)) },
  api: async (url, options = {}) => answer(url, options),
  toast: () => {},
  state: { tasks: [], runs: [], peers: [], runLinks: [], autoResumes: [], squads: [] },
  autoResumeEnabled: true,
  // A plan's card in Tasks, the parts these cases don't look at stubbed (as in tests/plan_family.test.cjs).
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  icon: () => null, ICONS: {}, cancelTask: () => {}, stepMovable: () => false,
  stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  renderSquads: () => {}, loadBadge: () => null, renderMergeCard() {},
  // Where Enter on a step of View graph goes: its task, in Tasks.
  showStep: (id) => shownSteps.push(id),
  // An evidence run's report, around its graph.
  hideTopicDelete() {}, renderMarkdown: (text) => document.createTextNode(text), inlineMd: (text) => text,
});
const scripts = ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js", "plan-designer.js",
  "models.js", "resume.js", "plan-family.js", "task-clear.js"];
for (const file of scripts) vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
mount(index, "section", 'aria-labelledby="tasks-h"');
for (const id of ["graph-dialog", "plan-editor", "playbook-dialog", "run-dialog"]) mount(index, "dialog", `id="${id}"`);
/// How wide the graph dialog's graph is in a window wider than the dialog: 1400 px less its
/// body's padding and its border.
const DIALOG_WIDTH = 1400 - 2 * 20 - 2;
$("#graph-dialog-graph").clientWidth = DIALOG_WIDTH;
// The plan editor's script wires up its views as it loads.
vm.runInContext(fs.readFileSync(path.join(ui, "plan-builder.js"), "utf8"), sandbox, { filename: "plan-builder.js" });
// The dialogs, wired up as app.js's init does it: Close, focus back where it was, Escape.
for (const wiring of ['$("#graph-close").addEventListener("click"', '$("#graph-dialog").addEventListener("close"', '$("#run-close").addEventListener("click"']) {
  const line = app.split(/\r?\n/).find((l) => l.includes(wiring));
  assert.ok(line, `app.js has ${wiring}`);
  vm.runInContext(line, sandbox);
}
for (const id of ["graph-dialog", "plan-editor", "playbook-dialog", "run-dialog"]) {
  assert.match(app, new RegExp(`"#${id}"[^\\]]*\\]\\) guardDialog\\(\\$\\(id\\)\\)`), `app.js guards #${id}`);
  sandbox.guardDialog($(`#${id}`));
}

/// The step whose card has the focus, if one has.
const focusedStep = () => document.activeElement.getAttribute?.("data-step") ?? null;
/// Presses `key` where the focus is.
const press = (key) => fire(document.activeElement, "keydown", { key });
/// Lets what the page started (a request, and what follows it) end.
async function settle() {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
}

/// The plan view drawn in `box`, failing unless it is the plan view (#1399): drawn at 100% (its
/// drawing as large as its layout, never shrunk), no text under 12 px and no word over an
/// arrow. Its cards by step, in tab order, each with its status (null without), what its lines
/// say by their role, whether it has a status icon, its role and its accessible name; its part
/// headers ([part, expanded]); its arrows drawn ("from->to apply" for a solid one, "after" for a
/// dotted one); the views it offers; its summary strip's segments by their names (null without
/// a strip); what its legend says; and the drawing's name.
function viewOf(box) {
  const pg = box.querySelector(".pg");
  assert.ok(pg, "the plan view is drawn");
  const svg = pg.querySelector(".pg-canvas .pg-svg");
  assert.deepEqual([svg.getAttribute("width"), svg.getAttribute("height")], svg.getAttribute("viewBox").split(" ").slice(2),
    "at 100%, never shrunk");
  const texts = svg.querySelectorAll("text");
  assert.ok(texts.length && texts.every((t) => Number(t.getAttribute("font-size")) >= 12), "no text under 12 px");
  assert.equal(svg.querySelectorAll(".pg-edges text").length, 0, "no word over an arrow");
  const said = (g) => {
    const lines = {};
    for (const t of g.querySelectorAll("text")) {
      const role = t.getAttribute("data-role");
      lines[role] = lines[role] ? `${lines[role]} ${t.textContent}` : t.textContent;
    }
    return lines;
  };
  const summary = pg.querySelector(".pg-summary");
  return {
    cards: new Map(svg.querySelectorAll(".pg-node").map((g) => [g.getAttribute("data-step"), {
      el: g, status: g.getAttribute("data-status"), lines: said(g), icon: Boolean(g.querySelector(".pg-icon")),
      role: g.getAttribute("role"), name: g.getAttribute("aria-label"),
    }])),
    parts: svg.querySelectorAll(".pg-part-toggle").map((t) => [t.getAttribute("data-part"), t.getAttribute("aria-expanded")]),
    arrows: svg.querySelectorAll(".pg-edges .pg-edge").map((e) => `${e.getAttribute("data-from")}->${e.getAttribute("data-to")} ${
      e.getAttribute("class").split(" ").find((c) => c !== "pg-edge").slice("pg-edge-".length)}`),
    views: pg.querySelectorAll('.pg-tools [role="radio"]').map((r) => r.textContent),
    strip: summary.hidden ? null : summary.querySelectorAll(".psum-seg").map((b) => b.getAttribute("aria-label")),
    legend: pg.querySelectorAll(".pg-legend li").map((li) => li.textContent),
    label: svg.getAttribute("aria-label"),
  };
}

/// The header of part `key` in `box`'s drawing, a button that folds and opens it.
const toggleIn = (box, key) => box.querySelectorAll(".pg-part-toggle").find((t) => t.getAttribute("data-part") === key);
/// The view switch's choice `name` in `box`.
const viewChoice = (box, name) => box.querySelectorAll('.pg-tools [role="radio"]').find((r) => r.textContent === name);

// ---------- ui/app.css, as the browser applies it ----------

/// ui/app.css's rules outside its @media blocks (which apply only sometimes), in order: each
/// rule's selectors and declarations.
const RULES = (() => {
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [];
  for (let at = 0; at < css.length;) {
    const open = css.indexOf("{", at);
    if (open < 0) break;
    let close = open + 1;
    for (let depth = 1; depth && close < css.length; close += 1) depth += css[close] === "{" ? 1 : css[close] === "}" ? -1 : 0;
    const head = css.slice(at, open).trim();
    if (!head.startsWith("@")) {
      const declarations = new Map();
      for (const d of css.slice(open + 1, close - 1).split(";")) {
        const colon = d.indexOf(":");
        if (colon > 0) declarations.set(d.slice(0, colon).trim(), d.slice(colon + 1).trim());
      }
      rules.push({ selectors: head.split(",").map((s) => s.trim()), declarations });
    }
    at = close;
  }
  return rules;
})();

/// How specific selector `sel` is: its ids, then its classes, attributes and states, then tags.
function specificity(sel) {
  const bare = sel.replace(/\[[^\]]*\]/g, "[]");
  const ids = (bare.match(/#[\w-]+/g) ?? []).length;
  const classes = (bare.match(/\.[\w-]+|\[\]|:(?!not\()[\w-]+/g) ?? []).length;
  const tags = (bare.match(/(?:^|[\s>+~(])[a-z][\w-]*/gi) ?? []).length;
  return ids * 10000 + classes * 100 + tags;
}

/// The value ui/app.css gives property `prop` (one that isn't inherited) on `el`: that of the
/// most specific rule matching it, the last of equal ones; null where none sets it. The fake page
/// reads no states (:hover) nor child or sibling combinators: a rule with one doesn't apply here.
function cssOf(el, prop) {
  let best = null;
  RULES.forEach((rule, order) => {
    const value = rule.declarations.get(prop);
    if (value == null) return;
    for (const sel of rule.selectors) {
      let hit = false;
      try {
        hit = el.matches(sel);
      } catch {
        hit = false;
      }
      const rank = [specificity(sel), order];
      if (hit && (!best || rank[0] > best.rank[0] || (rank[0] === best.rank[0] && rank[1] >= best.rank[1]))) best = { rank, value };
    }
  });
  return best?.value ?? null;
}

// ---------- plans ----------

/// When the cases' plans are seen, and the time `minutes` before it.
const NOW = Date.now();
const ago = (minutes) => NOW - minutes * 60_000;

/// A step of plan `plan` as GET /api/tasks gives it (docs/plan-view-data.md): its task `id`,
/// made with its plan 50 minutes ago.
const step = (plan, id, name, status, more = {}) => ({
  id, plan, step: name, status, target: "w1", provider: "copilot", prompt: `Do ${name}.`, started_ms: ago(50),
  plan_run: { started_ms: ago(50) }, ...more,
});

/// Plan `plan` under way, its tasks from `first`: part 1 (design, impl building on its work,
/// then pull request step ship-1) runs, and part 2 (docs, then pull request step ship-2) waits.
function running(plan = 7, first = 10) {
  return [
    step(plan, first, "design", "done", { finished_ms: ago(40), card: { peer: "w1", started_ms: ago(50) } }),
    step(plan, first + 1, "impl", "running", {
      after: ["design"], target: "w2", shape: { apply: "design" },
      progress: { phase: "running", text: "editing src/lib.rs" }, card: { peer: "w2", started_ms: ago(14) },
    }),
    step(plan, first + 2, "ship-1", "waiting", { after: ["impl"], pull_request: true }),
    step(plan, first + 3, "docs", "waiting", { after: ["ship-1"] }),
    step(plan, first + 4, "ship-2", "waiting", { after: ["docs"], pull_request: true }),
  ];
}

/// Tasks shows `tasks`, as the page draws it on each change.
function tasksAre(tasks) {
  sandbox.state.tasks = tasks;
  sandbox.renderTasks();
}

/// Presses plan `plan`'s View graph in Tasks, from the keyboard's focus on it: the dialog's
/// graph box.
async function viewGraph(plan) {
  const button = $(`#plan-graph-btn-${plan}`);
  assert.equal(button.textContent, "View graph");
  button.focus();
  await fire(button, "click");
  assert.ok($("#graph-dialog").open, "View graph opens the graph dialog");
  return $("#graph-dialog-graph");
}

// ---------- the places ----------

/// A plan of two parts: pull request step ship with the steps that lead to it (impl building on
/// design's work), then docs after it.
const PLAN = [
  "design @w1:app Write the design.",
  "impl after design @w2:app apply=design verify=test Build it.",
  "ship after impl pr @w2:app",
  "docs after ship @w1:app Write the docs.",
].join("\n");

async function editorCases() {
  // The plan editor holds a plan; its owner chooses its Graph tab, which checks the plan too.
  const checked = [];
  answer = (url, options) => {
    assert.equal(url, "/api/plans/check");
    checked.push(JSON.parse(options.body).text);
    return { ok: true, problems: [], steps: 4, claims: 0 };
  };
  $("#plan-editor-text").value = PLAN;
  $("#plan-editor").showModal();
  const tab = $("#plan-view").querySelectorAll('[role="radio"]').find((b) => b.textContent === "Graph");
  await fire(tab, "click");
  await settle();
  assert.equal($("#plan-editor-body").getAttribute("data-view"), "graph");
  assert.deepEqual(checked, [PLAN]);
  const box = $("#plan-editor-graph");

  // It draws the plan view from the plan's text: a card per step, in plan order, each saying
  // its name, what it does, its kind and who runs it, and its checks; in parts, its pull
  // request step with the steps that lead to it and then the step after it, each part open; the
  // arrows no other path implies, solid where a step builds on another's work and dotted where it
  // only runs after it; and the legend says what each line means.
  const view = viewOf(box);
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.lines]), [
    ["design", { name: "design", title: "Write the design.", kind: "Model step · @w1:app" }],
    ["impl", { name: "impl", title: "Build it.", kind: "Model step · @w2:app", checks: "Checks: test" }],
    ["ship", { name: "ship", kind: "Pull request step · @w2:app" }],
    ["docs", { name: "docs", title: "Write the docs.", kind: "Model step · @w1:app" }],
  ]);
  assert.deepEqual(view.parts, [["ship", "true"], ["*", "true"]]);
  assert.deepEqual(view.arrows, ["design->impl apply", "impl->ship after", "ship->docs after"]);
  assert.deepEqual(view.legend.slice(0, 2), [
    "Solid arrow: builds on the work of the step it comes from (apply)", "Dotted arrow: runs after the step it comes from",
  ]);
  // With no status: no card shows one (no stripe's color, icon or words), nor says one in its
  // name; the parts count their steps rather than what is done; and there is no summary strip,
  // no Timeline, no status in the legend and no Status column in the table.
  for (const [id, c] of view.cards) {
    assert.deepEqual([c.status, c.icon, c.lines.status], [null, false, undefined], `${id} shows no status`);
    assert.equal(c.role, "button");
  }
  assert.equal(view.cards.get("impl").name,
    "Step impl, Model step on @w2:app, checks test, after design, applies the work of design. Edit it");
  assert.deepEqual(box.querySelectorAll('.pg-part [data-role="progress"]').map((t) => t.textContent), ["3 steps", "1 step · after part 1"]);
  assert.equal(view.strip, null);
  assert.deepEqual(view.views, ["Graph", "Table"]);
  assert.ok(!view.legend.some((l) => ["Waiting", "Running", "Done", "Failed"].includes(l)));
  assert.ok(!box.querySelectorAll(".pg-table thead th").some((th) => th.textContent === "Status"));

  // Its keys work as before: choosing the tab puts the focus on the first step; Right follows
  // its arrow; Enter edits the step in the side panel, at its first field; Escape there goes back
  // to it on the graph, not out of the editor.
  assert.equal(focusedStep(), "design");
  await press("ArrowRight");
  assert.equal(focusedStep(), "impl");
  await press("Enter");
  const panel = box.querySelector(".pd-panel");
  assert.equal(panel.querySelector(".pd-h").textContent, "Step impl");
  assert.equal(document.activeElement.getAttribute("data-key"), "name");
  assert.ok(panel.contains(document.activeElement));
  await press("Escape");
  assert.equal(focusedStep(), "impl");
  assert.ok($("#plan-editor").open, "Escape in the panel doesn't close the editor");
  assert.equal(viewOf(box).cards.get("impl").el.getAttribute("aria-current"), "true", "the step edited stays chosen");

  // Drawn again as the text changes, still with no status.
  const longer = `${PLAN}\nreview after docs #qa:app Review the docs.`;
  $("#plan-editor-text").value = longer;
  await fire($("#plan-editor-text"), "input");
  await settle();
  const again = viewOf(box);
  assert.deepEqual([...again.cards.keys()], ["design", "impl", "ship", "docs", "review"]);
  assert.deepEqual(again.cards.get("review").lines, { name: "review", title: "Review the docs.", kind: "Squad step · #qa:app" });
  assert.ok([...again.cards.values()].every((c) => c.status === null && !c.icon));
  $("#plan-editor").close();
}

async function dialogCases() {
  // Plan 7 runs: its card in Tasks has View graph.
  tasksAre(running());
  const box = await viewGraph(7);
  const dialog = $("#graph-dialog");
  // Titled as the plan's card is, with its plan's ID.
  const title = `Plan 7 · started T${ago(50)}`;
  assert.equal($('[data-plan="7"] .task-title').textContent, title);
  assert.equal($("#graph-dialog-h").textContent, title);

  // The running plan's view: each card with its status as an icon, a color stripe and words;
  // the part that runs open and the one after it folded; its summary strip, a segment per step
  // in plan order; and its Graph, Timeline and Table.
  const view = viewOf(box);
  assert.equal(view.label, "Plan 7: 5 steps in 2 parts");
  assert.equal(box.querySelector(".pg-svg").getAttribute("width"), String(DIALOG_WIDTH), "laid out for the dialog's width");
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.status, c.icon, c.lines.status]), [
    ["design", "done", true, "Done on w1 in 10 min"],
    ["impl", "running", true, "Running on w2 for 14 min"],
    ["ship-1", "waiting", true, "Waiting for impl to finish"],
  ]);
  assert.deepEqual(view.parts, [["ship-1", "true"], ["ship-2", "false"]]);
  assert.deepEqual(view.strip, [
    "Step design: Done on w1 in 10 min", "Step impl: Running on w2 for 14 min", "Step ship-1: Waiting for impl to finish",
    "Step docs: Waiting for ship-1 to finish", "Step ship-2: Waiting for docs to finish",
  ]);
  assert.deepEqual(view.views, ["Graph", "Timeline", "Table"]);
  assert.equal(view.cards.get("impl").role, "button", "a step shows its task");

  // In a dialog that uses the window: up to about 1400 px wide and as tall as a dialog may be.
  // Its graph takes the height its heading and description leave, and the box of the view shown
  // (the drawing's canvas, the Timeline or the table) fills it, scrolling in itself, never shrunk
  // to a sliver; each is a region Tab stops on, so the keys scroll it too.
  assert.deepEqual(["width", "height"].map((p) => cssOf(dialog, p)), ["min(1400px, calc(100vw - 32px))", "calc(100vh - 64px)"]);
  assert.deepEqual(["height", "max-height"].map((p) => cssOf(dialog.querySelector(".dialog-body"), p)), ["100%", "none"]);
  assert.deepEqual([box, box.querySelector(".pg")].map((el) => [cssOf(el, "flex"), cssOf(el, "min-height")]),
    [["1 1 auto", "0"], ["1 1 auto", "0"]]);
  for (const cls of ["pg-canvas", "pg-timeline-box", "pg-table-box"]) {
    const el = box.querySelector(`.${cls}`);
    assert.deepEqual(["flex", "min-height", "max-height", "overflow"].map((p) => cssOf(el, p)), ["1 1 0", "200px", "none", "auto"], cls);
  }
  for (const cls of ["pg-timeline-box", "pg-table-box"]) {
    const el = box.querySelector(`.${cls}`);
    assert.deepEqual([el.getAttribute("role"), el.getAttribute("tabindex")], ["region", "0"], cls);
    assert.ok(el.getAttribute("aria-label") || el.getAttribute("aria-labelledby"), `${cls} is named`);
  }

  // Its keys work as before: it opens with the focus on the first step; Right follows its
  // arrow; Enter shows the step's task in Tasks, closing the dialog.
  assert.equal(focusedStep(), "design");
  await press("ArrowRight");
  assert.equal(focusedStep(), "impl");
  await press("Enter");
  assert.ok(!dialog.open);
  assert.deepEqual(shownSteps, [11]);
  // Escape closes it, the focus back on View graph, even once its card was drawn again.
  const opener = $("#plan-graph-btn-7");
  await viewGraph(7);
  assert.equal(focusedStep(), "design");
  tasksAre(running());
  assert.notEqual($("#plan-graph-btn-7"), opener, "the plan's card was drawn again");
  await press("Escape");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#plan-graph-btn-7"));

  // Another plan in its place, started the same minute, starts with its parts as the layout
  // opens them, though the last one had its second part opened.
  await viewGraph(7);
  await fire(toggleIn(box, "ship-2"), "click");
  assert.deepEqual(viewOf(box).parts, [["ship-1", "true"], ["ship-2", "true"]]);
  await press("Escape");
  tasksAre([...running(), ...running(8, 20)]);
  await viewGraph(8);
  assert.equal($("#graph-dialog-h").textContent, `Plan 8 · started T${ago(50)}`);
  assert.deepEqual(viewOf(box).parts, [["ship-1", "true"], ["ship-2", "false"]]);
  await press("Escape");
}

async function liveCases() {
  // Plan 7 runs, its graph open; the focus moves to impl, and the second part is opened.
  const tasks = running();
  tasksAre(tasks);
  const box = await viewGraph(7);
  await press("ArrowRight");
  assert.equal(focusedStep(), "impl");
  await fire(toggleIn(box, "ship-2"), "click");
  const seg = (id) => box.querySelectorAll(".psum-seg").find((b) => b.getAttribute("data-step") === id);
  const implSeg = seg("impl");
  /// The run moves on: the agent sends a step's task as it changes, as it does live.
  const moves = (i, change) => {
    tasks[i] = { ...tasks[i], ...change };
    sandbox.applyEvent({ type: "task", task: tasks[i] });
  };

  // impl is done and ship-1 starts: their cards, their segments and their part's progress say
  // so; the focus stays on impl and the part opened stays open.
  moves(1, { status: "done", finished_ms: ago(1), progress: undefined });
  moves(2, { status: "running", target: "w2", progress: { phase: "pull_request", text: "opening the pull request" }, card: { peer: "w2", started_ms: ago(1) } });
  let view = viewOf(box);
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.status, c.lines.status]), [
    ["design", "done", "Done on w1 in 10 min"],
    ["impl", "done", "Done on w2 in 13 min"],
    ["ship-1", "running", "Running on w2 for 1 min"],
    ["docs", "waiting", "Waiting for ship-1 to finish"],
    ["ship-2", "waiting", "Waiting for docs to finish"],
  ]);
  assert.equal(view.cards.get("ship-1").lines.now, "opening the pull request");
  assert.deepEqual(view.strip.slice(1, 3), ["Step impl: Done on w2 in 13 min", "Step ship-1: Running on w2 for 1 min"]);
  assert.equal(seg("impl"), implSeg, "the strip's segments change in place");
  assert.deepEqual(box.querySelectorAll('.pg-part [data-role="progress"]').map((t) => t.textContent),
    ["2/3 done · 1 running", "0/2 done · after part 1"]);
  assert.deepEqual(view.parts, [["ship-1", "true"], ["ship-2", "true"]]);
  assert.equal(focusedStep(), "impl");
  assert.ok(box.contains(document.activeElement));
  assert.equal($("#graph-dialog-h").textContent, `Plan 7 · started T${ago(50)}`);

  // On the Timeline, the rows move on too, and it stays chosen.
  await fire(viewChoice(box, "Timeline"), "click");
  const rows = () => box.querySelectorAll(".pg-timeline-box .ptl-row").map((r) => [r.getAttribute("data-step"), r.getAttribute("data-status")]);
  assert.deepEqual(rows().slice(0, 3), [["design", "done"], ["impl", "done"], ["ship-1", "running"]]);
  moves(2, { status: "done", finished_ms: ago(0), progress: undefined, pull: { number: 12, url: "https://github.com/o/r/pull/12" }, card: { peer: "w2", started_ms: ago(1), pull: { state: "merged" } } });
  assert.deepEqual(rows(), [["design", "done"], ["impl", "done"], ["ship-1", "done"], ["docs", "waiting"], ["ship-2", "waiting"]]);
  assert.equal(viewChoice(box, "Timeline").getAttribute("aria-checked"), "true");
  assert.ok(!box.querySelector(".pg-timeline-box").hidden);

  // In the table, a step's status moves on too, and it stays chosen.
  await fire(viewChoice(box, "Table"), "click");
  const statusOf = (id) => {
    const heads = box.querySelectorAll(".pg-table thead th").map((th) => th.textContent);
    const row = box.querySelectorAll(".pg-table tbody tr").find((r) => r.getAttribute("data-step") === id);
    return row.children[heads.indexOf("Status")].textContent;
  };
  assert.equal(statusOf("docs"), "Waiting");
  moves(3, { status: "running", progress: { phase: "running", text: "writing docs/guide.md" }, card: { peer: "w1", started_ms: ago(0) } });
  assert.equal(statusOf("docs"), "Running on w1 for less than a minute: writing docs/guide.md");
  assert.equal(viewChoice(box, "Table").getAttribute("aria-checked"), "true");

  // Another plan's step changing leaves this plan's view as it is.
  sandbox.applyEvent({ type: "task", task: step(8, 30, "other", "running") });
  assert.equal($("#graph-dialog-h").textContent, `Plan 7 · started T${ago(50)}`);
  await fire(viewChoice(box, "Graph"), "click");
  assert.deepEqual([...viewOf(box).cards.keys()], ["design", "impl", "ship-1", "docs", "ship-2"]);
  await press("Escape");
}

async function playbookCases() {
  // A built-in playbook, as GET /api/playbooks gives it, picked in Start from a playbook: its
  // plan names who runs each step with its variables, each with a default.
  const playbook = {
    name: "develop",
    description: "A change from its issue to its merged pull request",
    text: [
      "// A change from its issue to its merged pull request.",
      "claim: DEV-1 The change is made, with tests",
      "build @{{peer}}:{{folder}} issue={{issue}} verify={{quick}} claims=DEV-1 Make the change.",
      "review after build #{{reviewers}}:{{folder}} apply=build verify={{quick}} Review the change.",
      "accept after review approve @{{approver}} Accept the change.",
      "pull after accept pr @{{peer}}:{{folder}} Make the change",
      "release after pull approve @{{approver}} Release it.",
    ].join("\n"),
    vars: [["issue", "#12"], ["peer", "w1"], ["folder", "app"], ["reviewers", "qa"], ["quick", "test"], ["approver", "me"]]
      .map(([name, value]) => ({ name, default: value })),
    outline: { steps: ["Build it"], claims: [["DEV-1", "Made"]], needs: ["A peer"] },
  };
  vm.runInContext(`playbooks = ${JSON.stringify([playbook])};`, sandbox);
  $("#playbook-dialog").showModal();
  sandbox.showPlaybookDetail("develop");
  const detail = $("#playbook-detail");
  assert.ok(!detail.textContent.includes("null"), detail.textContent);
  const button = detail.querySelectorAll("button").find((b) => b.textContent === "View graph");
  button.focus();
  await fire(button, "click");
  assert.ok($("#graph-dialog").open);
  assert.equal($("#graph-dialog-h").textContent, "Playbook develop: its steps");

  // The plan view of its plan, its variables filled in, with no status, in the same dialog as a
  // running plan's: a card per step, its pull request step's part and the step after it, each
  // open; the arrows no other path implies, solid where a step builds on another's work; no
  // strip and no Timeline.
  const view = viewOf($("#graph-dialog-graph"));
  assert.equal(view.label, "Playbook develop: its steps: 5 steps in 2 parts");
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.lines]), [
    ["build", { name: "build", title: "Make the change.", kind: "Model step · @w1:app", checks: "Checks: test" }],
    ["review", { name: "review", title: "Review the change.", kind: "Squad step · #qa:app", checks: "Checks: test" }],
    ["accept", { name: "accept", title: "Accept the change.", kind: "Approval · @me" }],
    ["pull", { name: "pull", title: "Make the change", kind: "Pull request step · @w1:app" }],
    ["release", { name: "release", title: "Release it.", kind: "Approval · @me" }],
  ]);
  assert.deepEqual(view.parts, [["pull", "true"], ["*", "true"]]);
  assert.deepEqual(view.arrows, ["build->review apply", "review->accept after", "accept->pull after", "pull->release after"]);
  for (const [id, c] of view.cards) {
    assert.deepEqual([c.status, c.icon, c.lines.status, c.role], [null, false, undefined, "img"], `${id} shows no status and does nothing`);
  }
  assert.equal(view.strip, null);
  assert.deepEqual(view.views, ["Graph", "Table"]);

  // Its keys work as before: the focus on its first step, Right along its arrow, and Escape
  // closes it, back on View graph in the playbook's details.
  assert.equal(focusedStep(), "build");
  await press("ArrowRight");
  assert.equal(focusedStep(), "review");
  await press("Escape");
  assert.ok(!$("#graph-dialog").open && $("#playbook-dialog").open);
  assert.equal(document.activeElement, button);
  $("#playbook-dialog").close();
}

async function runCases() {
  // Evidence runs r7 and r8 of the same plan, as GET /api/runs/ID gives them: its pull request
  // step failed, so the step after it was skipped.
  const graph = [
    { id: "design", kind: "model", target: "@w1:app", model: "gpt-5.1", checks: [], after: [], status: "done",
      issue: { number: 21, url: "https://github.com/o/r/issues/21" } },
    { id: "impl", kind: "model", target: "@w2:app", checks: ["test"], after: ["design"], apply: "design", status: "done" },
    { id: "ship", kind: "pr", target: "@w2:app", after: ["impl"], status: "failed" },
    { id: "docs", kind: "model", target: "@w1:app", after: ["ship"], status: "skipped" },
  ];
  answer = (url) => {
    assert.ok(["/api/runs/r7", "/api/runs/r8"].includes(url), url);
    return {
      verdict: "Not proven: step ship failed", summary: { passed: false }, signatures: [], previews: [], documents: 0,
      pull_requests: [], workiq: [], e2e: 0, perf: 0, report: "# The run", graph,
    };
  };
  await sandbox.openRun("r7");
  assert.ok($("#run-dialog").open);
  // Its keys work as before: it opens on Close, and Tab reaches each step.
  assert.equal(document.activeElement, $("#run-close"));
  assert.ok(!$("#run-graph").hidden);
  const box = $("#run-graph-view");

  // The plan view of its steps, named by its run: each card with how it ended as an icon, a
  // color stripe and words; the part with the failed step open, the skipped one folded; the
  // legend says what each status means; no strip, and no Timeline for a run that ended.
  const view = viewOf(box);
  assert.equal(view.label, "Evidence run r7's steps: 4 steps in 2 parts");
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.status, c.icon, c.lines.status, c.role]), [
    ["design", "done", true, "Done", "img"], ["impl", "done", true, "Done", "img"], ["ship", "failed", true, "Failed", "img"],
  ]);
  assert.ok([...view.cards.values()].every((c) => c.el.getAttribute("tabindex") === "0"));
  assert.deepEqual(view.parts, [["ship", "true"], ["*", "false"]]);
  assert.deepEqual(view.arrows, ["design->impl apply", "impl->ship after"]);
  assert.ok(["Done", "Failed", "Skipped"].every((s) => view.legend.includes(s)), view.legend.join(" | "));
  assert.equal(view.strip, null);
  assert.deepEqual(view.views, ["Graph", "Table"]);

  // Another run opened in its place starts with its parts as the layout opens them, though the
  // part of the last one was folded.
  await fire(toggleIn(box, "ship"), "click");
  assert.deepEqual(viewOf(box).parts, [["ship", "false"], ["*", "false"]]);
  await sandbox.openRun("r8");
  const next = viewOf(box);
  assert.equal(next.label, "Evidence run r8's steps: 4 steps in 2 parts");
  assert.deepEqual(next.parts, [["ship", "true"], ["*", "false"]]);
  $("#run-dialog").close();
}

const sections = { editor: editorCases, dialog: dialogCases, live: liveCases, playbook: playbookCases, run: runCases };
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
