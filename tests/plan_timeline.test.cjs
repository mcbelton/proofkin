// Cases for the plan view's Timeline (ui/plan-timeline.js, #1399), a view of a running plan's
// graph (ui/plan-graph.js), run by tests/ui.rs one section at a time in node: the scripts are
// loaded after app.js's functions (tests/app-loader.cjs), as the page loads them, on the small
// fake page of tests/fake-page.cjs. Each prints "ok: <section>".
// - `rows`: the Timeline tab, offered for a running plan's graph only, between Graph and Table;
//   one row per step, grouped by the layout's parts, in plan order (a plan of one part has no
//   headings); it stays chosen as the plan moves on;
// - `bars`: a bar from when each step started to when it ended, or to now while it runs, in its
//   status's color as its card's stripe is (done, failed, running), labeled with its status in
//   words, its peer and how long it took; its waits for a free slot, CI or a person striped on
//   it, apart from its work, and said in words; carried steps before the resume line;
// - `now`: the line for now in every row, where the running bars end, kept up as time passes
//   (drawn again every 30 s by the page's clock, while it shows); none once the plan ended,
//   whose axis ends when it did; a step that ended as Lost contact ends there too;
// - `waiting`: the steps not started say what they wait for: the steps before them, a pause,
//   the plan's wait: lines, or to start; skipped and cancelled ones say so; a step under way
//   that only waits has its bar, its wait striped on it; a carried step without times links
//   to the earlier plan's Timeline.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, setTimeout, clearTimeout, console }, statement("let graphShown"));
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js", "plan-family.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const G = vm.runInContext("planGraph", sandbox);
const stamp = vm.runInContext("stamp", sandbox);

/// The time the cases are drawn as of (show's `now`), and the time `minutes` before it.
const NOW = Date.UTC(2026, 11, 8, 10, 0, 0);
const ago = (minutes) => NOW - minutes * 60_000;

/// A task as GET /api/tasks gives a step of running plan 7.
const task = (id, step, status, more = {}) => ({
  id, plan: 7, step, status, target: "w1", prompt: `Do ${step}.`, provider: "copilot", started_ms: ago(60), ...more,
});

/// `tasks` drawn as a running plan's graph, as of NOW, in a new box 760 px wide: `show(list,
/// now)` draws it again there; `open()` chooses the Timeline; its box, rows, a step's row, bar
/// and label, and the switch's choices by name.
function pageOf(tasks) {
  const box = new Element("div");
  box.clientWidth = 760;
  document.body.append(box);
  const show = (list, now = NOW) => G.show(box, G.fromTasks(list), {
    label: "Plan 7", now, onActivate: () => {}, actionLabel: "Show its task",
  });
  show(tasks);
  const timeline = box.querySelector(".pg-timeline-box");
  const rows = () => timeline.querySelectorAll(".ptl-row");
  const row = (id) => rows().find((r) => r.getAttribute("data-step") === id);
  const radio = (name) => box.querySelectorAll('[role="radio"]').find((r) => r.textContent === name);
  return {
    box,
    show,
    timeline,
    rows,
    row,
    radio,
    open: () => fire(radio("Timeline"), "click"),
    bar: (id) => row(id).querySelector(".ptl-bar"),
    label: (id) => row(id).querySelector(".ptl-label"),
    radios: () => box.querySelectorAll('[role="radio"]'),
  };
}

/// Where `node` is placed (its CSSOM left and width), in percent.
const placeOf = (node) => [Number.parseFloat(node.style.left), Number.parseFloat(node.style.width)];

/// The bodies of app.css's rules for `selector` (one of a rule's selectors), joined.
function rulesFor(selector) {
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  return [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, sels]) => sels.split(",").map((s) => s.trim()).includes(selector))
    .map(([, , body]) => body.trim()).join(" ");
}

/// A plan of three parts: pull request step ship-1 with the steps that lead to it, ship-2 with
/// its own, then a sign-off; part 1 runs.
function threeParts() {
  return [
    task(1, "design", "done", { finished_ms: ago(40), card: { peer: "w1", started_ms: ago(50) } }),
    task(2, "impl", "running", {
      after: ["design"], target: "w2", shape: { apply: "design" }, progress: { phase: "running", text: "editing src/lib.rs" },
      card: { peer: "w2", started_ms: ago(14) },
    }),
    task(3, "ship-1", "waiting", { after: ["impl"], pull_request: true }),
    task(4, "docs", "waiting", { after: ["ship-1"] }),
    task(5, "review", "waiting", { after: ["docs"] }),
    task(6, "ship-2", "waiting", { after: ["review"], pull_request: true }),
    task(7, "signoff", "waiting", { after: ["ship-2"], approval: true, target: "carol" }),
  ].map((t) => ({ ...t, plan_run: { started_ms: ago(50) } }));
}

async function rowsCases() {
  // The page loads the Timeline's script before the plan graph's, which draws it.
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const loaded = (file) => index.indexOf(`<script src="/${file}?v={{version}}" defer></script>`);
  assert.ok(loaded("plan-timeline.js") > 0 && loaded("plan-timeline.js") < loaded("plan-graph.js"), "plan-timeline.js loads before plan-graph.js");

  // A running plan's graph offers it as a view, between the graph and the table; it is drawn
  // once chosen.
  const page = pageOf(threeParts());
  const { box, timeline, radios } = page;
  const checked = () => radios().map((r) => [r.textContent, r.getAttribute("aria-checked"), r.getAttribute("tabindex")]);
  assert.deepEqual(checked(), [["Graph", "true", "0"], ["Timeline", "false", "-1"], ["Table", "false", "-1"]]);
  assert.ok(timeline.hidden);
  assert.equal(timeline.children.length, 0);
  // The arrow keys go through the views, round, as a radio group's do.
  const press = async (key) => {
    await fire(document.activeElement, "keydown", { key });
    return document.activeElement.textContent;
  };
  radios()[0].focus();
  assert.equal(await press("ArrowRight"), "Timeline");
  assert.deepEqual(checked(), [["Graph", "false", "-1"], ["Timeline", "true", "0"], ["Table", "false", "-1"]]);
  const canvas = box.querySelector(".pg-canvas");
  const table = box.querySelector(".pg-table-box");
  assert.ok(!timeline.hidden && canvas.hidden && table.hidden, "the Timeline shows in the graph's place");
  assert.ok(box.querySelector(".pg-legend").hidden, "with its own key, not the graph's legend");
  assert.ok(!box.querySelector(".pg-summary").hidden, "under the summary strip");
  assert.equal(await press("ArrowRight"), "Table");
  assert.ok(timeline.hidden && !table.hidden);
  assert.equal(await press("ArrowDown"), "Graph", "round to the first");
  assert.ok(timeline.hidden && !canvas.hidden);
  assert.equal(await press("ArrowLeft"), "Table", "and back round to the last");
  assert.equal(await press("ArrowUp"), "Timeline");
  assert.ok(!timeline.hidden);
  // Opening the dialog on it focuses its choice.
  document.body.focus();
  assert.ok(G.focusFirst(box));
  assert.equal(document.activeElement, page.radio("Timeline"));

  // One row per step, folded parts' too, grouped by the layout's parts, each headed with its
  // number, title and progress as its header in the graph is, its steps in plan order.
  const root = timeline.querySelector(".ptl");
  assert.equal(root.getAttribute("role"), "group");
  const parts = timeline.querySelectorAll(".ptl-part");
  assert.deepEqual(parts.map((p) => [
    p.getAttribute("data-part"),
    p.querySelector("h3.ptl-part-h").textContent,
    p.querySelector(".ptl-part-progress").textContent,
    p.querySelectorAll(".ptl-row").map((r) => r.getAttribute("data-step")),
  ]), [
    ["ship-1", "Part 1 of 3 · Do ship-1.", "1/3 done · 1 running", ["design", "impl", "ship-1"]],
    ["ship-2", "Part 2 of 3 · Do ship-2.", "0/3 done · after part 1", ["docs", "review", "ship-2"]],
    ["*", "Part 3 of 3 · after the last pull request", "0/1 done · after part 2", ["signoff"]],
  ]);
  assert.deepEqual(["ship-1", "ship-2", "*"].map((k) => box.querySelectorAll(".pg-part-toggle")
    .find((t) => t.getAttribute("data-part") === k).getAttribute("aria-expanded")), ["true", "false", "false"],
  "though parts 2 and 3 are folded in the graph");
  // Each row names its step, with its status.
  assert.deepEqual(page.rows().map((r) => [r.querySelector(".ptl-name").textContent, r.getAttribute("data-status")]), [
    ["design", "done"], ["impl", "running"], ["ship-1", "waiting"], ["docs", "waiting"], ["review", "waiting"],
    ["ship-2", "waiting"], ["signoff", "waiting"],
  ]);

  // Drawn again as the plan moves on, it stays chosen, with the steps as they are now.
  const moved = threeParts();
  moved[1] = { ...moved[1], status: "done", finished_ms: ago(1), progress: undefined };
  moved[2] = { ...moved[2], status: "running", target: "w3", card: { peer: "w3", started_ms: ago(1) } };
  page.show(moved);
  assert.ok(!timeline.hidden && canvas.hidden);
  assert.equal(page.radio("Timeline").getAttribute("aria-checked"), "true");
  assert.deepEqual(["impl", "ship-1"].map((id) => page.row(id).getAttribute("data-status")), ["done", "running"]);
  assert.equal(timeline.querySelector(".ptl-part-progress").textContent, "2/3 done · 1 running");

  // A step's segment in the summary strip goes to its card in the graph.
  await fire(box.querySelectorAll(".psum-seg").find((b) => b.getAttribute("data-step") === "review"), "click");
  assert.ok(timeline.hidden && !canvas.hidden);
  assert.equal(document.activeElement.getAttribute("data-step"), "review");
  assert.equal(document.activeElement.getAttribute("class"), "pg-node");
  await page.open();
  assert.ok(!timeline.hidden);

  // Another graph in its place that isn't a running plan's (the plan editor's) offers the graph
  // and the table only, and shows the graph.
  G.show(box, G.fromText("a @w:app one\nb after a @w:app two"), { label: "Plan" });
  assert.deepEqual(checked(), [["Graph", "true", "0"], ["Table", "false", "-1"]]);
  assert.ok(timeline.hidden && !canvas.hidden);
  box.remove();

  // A plan of one part has no part headings: its rows, in plan order.
  const one = pageOf([
    task(11, "a", "done", { finished_ms: ago(30), card: { peer: "w1", started_ms: ago(40) } }),
    task(12, "b", "running", { after: ["a"], card: { peer: "w1", started_ms: ago(30) } }),
    task(13, "c", "waiting", { after: ["b"] }),
  ]);
  await one.open();
  assert.equal(one.timeline.querySelectorAll(".ptl-part").length, 0);
  assert.equal(one.timeline.querySelectorAll("h3").length, 0);
  assert.deepEqual(one.rows().map((r) => r.getAttribute("data-step")), ["a", "b", "c"]);
  one.box.remove();
}

/// A running plan's steps that started at their times, from 80 min before NOW (the plan's
/// start), with `more` on each plan_run: design (done, waited for a free slot first), impl
/// (failed), review (running) and pull request step ship (waited for CI, and waits for a
/// person now).
function started(more = {}) {
  return [
    task(21, "design", "done", {
      finished_ms: ago(60), card: { peer: "w1", started_ms: ago(80), waits: [{ kind: "slot", since_ms: ago(80), until_ms: ago(75) }] },
    }),
    task(22, "impl", "failed", {
      after: ["design"], target: "w2", finished_ms: ago(40), card: { peer: "w2", started_ms: ago(60), failure: "check lint failed" },
    }),
    task(23, "review", "running", {
      after: ["design"], target: "w3", progress: { phase: "running", text: "reading the diff" }, card: { peer: "w3", started_ms: ago(20) },
    }),
    task(24, "ship", "running", {
      after: ["design"], pull_request: true, target: "w", pull: { number: 12, url: "https://github.com/o/r/pull/12" },
      progress: { phase: "pull_request", waiting: "person", text: "a check failed that a person must fix" },
      card: {
        kind: "pr", peer: "w", started_ms: ago(40), pull: { state: "open", ci: "failing" },
        waits: [{ kind: "ci", since_ms: ago(40), until_ms: ago(25) }, { kind: "person", since_ms: ago(25) }],
      },
    }),
  ].map((t) => ({ ...t, plan_run: { started_ms: ago(80), ...more } }));
}

async function barsCases() {
  const page = pageOf(started());
  await page.open();
  const { bar, label, row } = page;
  assert.equal(page.timeline.querySelector(".ptl-resume"), null);
  // A bar per step from when it started to when it ended, or to now while it goes, along the
  // plan's 80 minutes: in percent of the row's track.
  assert.deepEqual(Object.fromEntries(["design", "impl", "review", "ship"].map((id) => [id, [bar(id).getAttribute("data-status"), ...placeOf(bar(id))]])), {
    design: ["done", 0, 25],
    impl: ["failed", 25, 25],
    review: ["running", 75, 25],
    ship: ["needs_you", 50, 50],
  });
  // Colored by its status as the cards' stripes are: done green, failed red, running in the
  // accent, paused and cancelled amber, resumed teal, and waiting and skipped gray.
  for (const [status, token] of [
    ["done", "--success"], ["failed", "--danger"], ["running", "--accent"], ["paused", "--warn"], ["resumed", "--info"],
    ["waiting", "--muted"], ["skipped", "--muted"], ["cancelled", "--warn"],
  ]) {
    assert.ok(rulesFor(`.ptl-bar[data-status="${status}"]`).includes(`background: var(${token})`), `a ${status} bar is ${token}`);
    assert.ok(rulesFor(`.pg-node[data-status="${status}"] .pg-bar`).includes(`fill: var(${token})`), `as a ${status} card's stripe is`);
  }
  // Labeled in words under it: its status, its peer and how long it took (or has so far), why
  // it failed, and its waits; so a status never shows by color alone, and a screen reader
  // reads the row's words, the bar being drawn only.
  assert.deepEqual(["design", "impl", "review", "ship"].map((id) => label(id).textContent), [
    "Done · w1 · 20 min · waited 5 min for a free slot",
    "Failed · w2 · 20 min · check lint failed",
    "Running · w3 · 20 min so far",
    "Needs you · w · 40 min so far · waited 15 min for CI, waiting for a person for 25 min",
  ]);
  assert.equal(row("impl").textContent, "implFailed · w2 · 20 min · check lint failed");
  for (const id of ["design", "impl", "review", "ship"]) {
    assert.equal(bar(id).parentNode.getAttribute("aria-hidden"), "true", id);
  }
  // Its tooltip says when it started and ended.
  assert.equal(bar("design").getAttribute("title"),
    `Done · w1 · 20 min · waited 5 min for a free slot. Started ${stamp(ago(80))}, ended ${stamp(ago(60))}`);
  assert.equal(bar("review").getAttribute("title"), `Running · w3 · 20 min so far. Started ${stamp(ago(20))}`);
  // Its words go from its start, or up to its end when it is on the right half.
  assert.deepEqual(["design", "impl", "review", "ship"].map((id) => [
    label(id).getAttribute("class"), label(id).style.marginLeft ?? null, label(id).style.marginRight ?? null,
  ]), [
    ["ptl-label", "0%", null],
    ["ptl-label", "25%", null],
    ["ptl-label ptl-label-end", null, "0%"],
    ["ptl-label ptl-label-end", null, "0%"],
  ]);

  // The waits its agent recorded are striped on its bar, apart from its work, each in percent
  // of the bar with what it waited for: design waited 5 of its 20 min for a free slot; ship 15
  // of its 40 for CI, and waits for a person since.
  const waits = (id) => bar(id).querySelectorAll(".ptl-wait").map((w) => [
    w.getAttribute("data-wait"), ...placeOf(w), w.getAttribute("data-open"), w.getAttribute("title"),
  ]);
  assert.deepEqual(waits("design"), [["slot", 0, 25, null, "Waited 5 min for a free slot"]]);
  assert.deepEqual(waits("ship"), [
    ["ci", 0, 37.5, null, "Waited 15 min for CI"],
    ["person", 37.5, 62.5, "true", "Waiting for a person for 25 min"],
  ]);
  assert.deepEqual([waits("impl"), waits("review")], [[], []], "all work");
  assert.match(rulesFor(".ptl-wait"), /background: repeating-linear-gradient\(135deg, transparent 0 3px, var\(--surface\) 3px 6px\)/,
    "striped in its bar's color: the work is solid");
  assert.match(rulesFor(".ptl-bar"), /position: absolute;.*min-width: 4px;.*overflow: hidden;.*background: var\(--muted\)/);
  assert.equal(page.timeline.querySelector(".ptl-key").textContent,
    "Each bar runs from when its step started to when it ended, or to now, where the line is. "
    + "A striped stretch of a bar is time its step waited, apart from its work: its words say what for.");
  // In Windows high contrast, bars are drawn in the text's color and waits hollow.
  const forced = fs.readFileSync(path.join(ui, "app.css"), "utf8").split("@media (forced-colors: active)")
    .map((block) => block.slice(0, block.indexOf("\n}\n"))).join("\n");
  assert.ok(forced.includes(".ptl-bar, .ptl-bar[data-status] { forced-color-adjust: none; background: CanvasText; }"));
  assert.ok(forced.includes(".ptl-wait { forced-color-adjust: none; background: Canvas; border: 1px solid CanvasText; }"));

  // A wait still open when its step ended ends with it, and one from before the step started
  // starts with it; a step with no end has its bar all the same, at its start.
  page.show(started().map((t) => (t.step === "impl" ? { ...t, card: { ...t.card, waits: [{ kind: "person", since_ms: ago(70) }] } }
    : t.step === "design" ? { ...t, finished_ms: undefined } : t)));
  assert.deepEqual(waits("impl"), [["person", 0, 100, null, "Waited 20 min for a person"]]);
  assert.equal(label("impl").textContent, "Failed · w2 · 20 min · check lint failed · waited 20 min for a person");
  assert.deepEqual(placeOf(bar("design")), [0, 0]);
  assert.equal(label("design").textContent, "Done · w1");
  page.box.remove();

  // A second resume: neither the original tasks nor the intermediate plan are in the list.
  const steps = [
    task(81, "code", "done", {
      carried_from: { plan: 5, run: "r5", task: 51 }, started_ms: ago(120), finished_ms: ago(48),
      card: { peer: "w2", started_ms: ago(120) },
    }),
    task(82, "docs", "done", {
      carried_from: { plan: 5, run: "r5", task: 52 }, finished_ms: ago(72),
      card: { peer: "w3", started_ms: ago(108), waits: [{ kind: "slot", since_ms: ago(108), until_ms: ago(99) }] },
    }),
    task(83, "join", "running", { after: ["code", "docs"], card: { peer: "w1", started_ms: ago(24) } }),
  ].map((t) => ({ ...t, resumes: "r6", plan_run: { started_ms: ago(24) } }));
  sandbox.state = { tasks: steps, runs: [] };
  assert.equal(sandbox.planTitle(7, steps), `Plan 7 · started ${stamp(ago(24))}`);
  const resumed = pageOf(steps);
  const status = (id) => resumed.box.querySelectorAll(`.pg-node[data-step="${id}"] text[data-role="status"]`)
    .map((line) => line.textContent).join(" ");
  assert.equal(status("code"), "Done in plan 5 on w2 in 1 h 12 min");
  await fire(resumed.radio("Table"), "click");
  assert.equal(resumed.box.querySelector('tr[data-step="docs"] .pg-said').textContent, "Done in plan 5 on w3 in 36 min");
  await resumed.open();
  assert.deepEqual(resumed.timeline.querySelectorAll(".ptl-axis span").map((s) => s.textContent), [stamp(ago(120)), "Now"]);
  assert.equal(resumed.timeline.querySelector(".ptl-resume-label").textContent, "plan 7 resumed here");
  assert.ok(resumed.timeline.querySelector(".ptl").getAttribute("aria-label").includes(`plan 7 resumed at ${stamp(ago(24))}`));
  assert.deepEqual(resumed.rows().map((r) => r.querySelector(".ptl-resume").style.left), ["80%", "80%", "80%"]);
  // The two bars overlap and both end before the new step starts at 80%.
  assert.deepEqual(["code", "docs", "join"].map((id) => placeOf(resumed.bar(id))), [[0, 60], [10, 30], [80, 20]]);
  assert.deepEqual(["code", "docs", "join"].map((id) => resumed.bar(id).getAttribute("data-carried")), ["5", "5", null]);
  assert.match(rulesFor(".ptl-bar[data-carried]"), /background: var\(--muted\)/);
  assert.equal(resumed.label("code").textContent, "Done in plan 5 · w2 · 1 h 12 min");
  assert.equal(resumed.label("docs").textContent, "Done in plan 5 · w3 · 36 min · waited 9 min for a free slot");
  assert.deepEqual(placeOf(resumed.bar("docs").querySelector(".ptl-wait")), [0, 25]);
  // Even inside the first minute, neither axis padding nor a wait that predates the step
  // should push its original start away from the left edge.
  resumed.show([
    task(84, "quick", "done", {
      carried_from: { plan: 6, run: "r6", task: 64 }, finished_ms: NOW - 20_000,
      card: { started_ms: NOW - 30_000, waits: [{ kind: "slot", since_ms: ago(2), until_ms: NOW - 25_000 }] },
    }),
    task(85, "next", "running", { card: { started_ms: NOW - 15_000 } }),
  ].map((t) => ({ ...t, plan_run: { started_ms: NOW - 15_000 } })));
  assert.deepEqual(placeOf(resumed.bar("quick")), [0, 33.333]);
  assert.equal(resumed.row("quick").querySelector(".ptl-resume").style.left, "50%");
  resumed.box.remove();
}

async function nowCases() {
  const page = pageOf(started());
  await page.open();
  const { timeline, bar } = page;
  // While the plan goes, a line marks now in every row, at the end of its track: where the
  // bars of the steps under way end.
  const lines = () => timeline.querySelectorAll(".ptl-now");
  assert.equal(lines().length, page.rows().length);
  for (const line of lines()) {
    assert.equal(line.style.left, "100%");
    assert.equal(line.getAttribute("aria-hidden"), "true");
    assert.ok(line.parentNode.matches(".ptl-track"));
  }
  for (const id of ["review", "ship"]) assert.equal(placeOf(bar(id)).reduce((a, b) => a + b), 100, `${id} runs to now`);
  assert.ok(placeOf(bar("impl")).reduce((a, b) => a + b) < 100, "impl ended before");
  // Over the rows, the plan's start and now; its name says the same.
  const axis = () => timeline.querySelector(".ptl-head").querySelectorAll(".ptl-axis span").map((s) => s.textContent);
  assert.deepEqual(axis(), [stamp(ago(80)), "Now"]);
  assert.equal(timeline.querySelector(".ptl-head").getAttribute("aria-hidden"), "true");
  assert.equal(timeline.querySelector(".ptl").getAttribute("aria-label"), `Timeline of 4 steps, from ${stamp(ago(80))} to now`);
  assert.match(rulesFor(".ptl-now"), /position: absolute; top: -7px; bottom: -7px; width: 2px;.*background: var\(--text\)/);

  // As time passes it keeps up: 20 min later the line is still now, the running bar runs on to
  // it and says so, and the bars that ended keep their times, on the longer axis.
  page.show(started(), NOW + 20 * 60_000);
  assert.ok(lines().every((line) => line.style.left === "100%"));
  assert.deepEqual(["design", "impl", "review"].map((id) => placeOf(bar(id))), [[0, 20], [20, 20], [60, 40]]);
  assert.equal(page.label("review").textContent, "Running · w3 · 40 min so far");
  assert.equal(page.label("design").textContent, "Done · w1 · 20 min · waited 5 min for a free slot");

  // Once the plan ended there is no line for now: its axis ends when the plan did.
  const ended = started({ ended_ms: ago(5) }).map((t) => (["review", "ship"].includes(t.step)
    ? { ...t, status: "done", finished_ms: ago(5), progress: undefined } : t));
  page.show(ended, NOW + 60 * 60_000);
  assert.equal(lines().length, 0);
  assert.deepEqual(axis(), [stamp(ago(80)), stamp(ago(5))]);
  assert.equal(timeline.querySelector(".ptl").getAttribute("aria-label"), `Timeline of 4 steps, from ${stamp(ago(80))} to ${stamp(ago(5))}`);
  assert.deepEqual(["design", "review", "ship"].map((id) => placeOf(bar(id))), [[0, 26.667], [80, 20], [53.333, 46.667]]);
  assert.equal(page.label("review").textContent, "Done · w3 · 15 min");
  assert.equal(page.label("ship").textContent, "Done · w · 35 min · waited 15 min for CI and 20 min for a person");
  assert.ok(!timeline.querySelector(".ptl-key").textContent.includes("now"));
  page.box.remove();

  // A step that ended as its peer went away keeps Lost contact, yet ended: its bar stops when it
  // did and the plan's axis doesn't run on to now (#2620). One that hasn't ended goes on.
  const T = vm.runInContext("planTimeline", sandbox);
  const lostStep = (more) => ({ id: "impl", status: "lost_contact", peer: "w2", startedMs: ago(40), failure: "w2 went away", ...more });
  const lost = T.of([lostStep({ endedMs: ago(30) })], { now: NOW });
  assert.equal(lost.going, false);
  assert.equal(lost.end, ago(30));
  assert.equal(lost.rows[0].label, "Lost contact · w2 · 10 min · w2 went away");
  const still = T.of([lostStep({})], { now: NOW });
  assert.equal(still.going, true);
  assert.equal(still.rows[0].label, "Lost contact · w2 · 40 min so far · w2 went away");

  // Drawn as of the page's clock (no set time), a Timeline that shows a running plan is drawn
  // again every 30 s as the clock moves on, with the strip over it, until the plan ends.
  const timers = [];
  const pending = () => timers.filter((t) => t.live);
  const [setTimer, clearTimer] = [sandbox.setTimeout, sandbox.clearTimeout];
  sandbox.setTimeout = (fn, ms) => timers.push({ fn, ms, live: true });
  sandbox.clearTimeout = (id) => {
    if (id) timers[id - 1].live = false;
  };
  sandbox.clockNow = NOW;
  vm.runInContext("globalThis.realNow = Date.now; Date.now = () => globalThis.clockNow;", sandbox);
  try {
    const clocked = new Element("div");
    clocked.clientWidth = 760;
    document.body.append(clocked);
    G.show(clocked, G.fromTasks(started()), { label: "Plan 8" });
    await fire(clocked.querySelectorAll('[role="radio"]').find((r) => r.textContent === "Timeline"), "click");
    const said = (id) => clocked.querySelectorAll(".ptl-row").find((r) => r.getAttribute("data-step") === id).querySelector(".ptl-label").textContent;
    const segment = (id) => clocked.querySelectorAll(".psum-seg").find((b) => b.getAttribute("data-step") === id).getAttribute("aria-label");
    assert.deepEqual(pending().map((t) => t.ms), [30_000]);
    assert.equal(said("review"), "Running · w3 · 20 min so far");
    sandbox.clockNow = NOW + 10 * 60_000;
    const tick = pending()[0];
    tick.live = false;
    tick.fn();
    assert.equal(said("review"), "Running · w3 · 30 min so far");
    assert.equal(segment("review"), "Step review: Running on w3 for 30 min");
    assert.deepEqual(pending().map((t) => t.ms), [30_000], "and again in 30 s");
    // Not while it doesn't show (its dialog closed): that tick draws nothing, and is the last.
    clocked.clientWidth = 0;
    sandbox.clockNow = NOW + 20 * 60_000;
    const hidden = pending()[0];
    hidden.live = false;
    hidden.fn();
    assert.equal(said("review"), "Running · w3 · 30 min so far");
    assert.equal(pending().length, 0, "no more ticks while it doesn't show");
    clocked.clientWidth = 760;
    G.show(clocked, G.fromTasks(started({ ended_ms: ago(5) }).map((t) => (["review", "ship"].includes(t.step)
      ? { ...t, status: "done", finished_ms: ago(5), progress: undefined } : t))), { label: "Plan 8" });
    assert.equal(pending().length, 0, "nothing changes once the plan ended");
    clocked.remove();

    // So do its bars when no card says how long anything has gone on (a step paused on its
    // peer), also once the dialog fits the graph to its width.
    const quiet = new Element("div");
    quiet.clientWidth = 760;
    document.body.append(quiet);
    sandbox.clockNow = NOW;
    G.show(quiet, G.fromTasks([
      task(61, "a", "done", { finished_ms: ago(20), card: { peer: "w1", started_ms: ago(30) } }),
      task(62, "b", "waiting", { after: ["a"], progress: { phase: "peer_paused", text: "w1 is paused" }, card: { peer: "w1", started_ms: ago(20) } }),
    ]), { label: "Plan 9" });
    assert.equal(pending().length, 0, "the graph's cards don't change as time passes");
    await fire(quiet.querySelectorAll('[role="radio"]').find((r) => r.textContent === "Timeline"), "click");
    G.fit(quiet);
    assert.deepEqual(pending().map((t) => t.ms), [30_000]);
    const paused = () => quiet.querySelectorAll(".ptl-row").find((r) => r.getAttribute("data-step") === "b").querySelector(".ptl-label").textContent;
    assert.equal(paused(), "Paused · w1 · 20 min so far");
    sandbox.clockNow = NOW + 5 * 60_000;
    pending()[0].fn();
    assert.equal(paused(), "Paused · w1 · 25 min so far");
    quiet.remove();
  } finally {
    vm.runInContext("Date.now = globalThis.realNow;", sandbox);
    Object.assign(sandbox, { setTimeout: setTimer, clearTimeout: clearTimer });
  }
}

async function waitingCases() {
  // A plan under way: what each step that hasn't started waits for, in its card's words, in
  // place of a bar.
  const page = pageOf([
    task(31, "design", "done", { finished_ms: ago(20), card: { peer: "w1", started_ms: ago(30) } }),
    task(32, "impl", "running", { after: ["design"], target: "w2", progress: { phase: "running", text: "editing" }, card: { peer: "w2", started_ms: ago(20) } }),
    task(33, "docs", "waiting", { after: ["impl"] }),
    task(34, "review", "waiting", { after: ["impl", "docs"] }),
    task(35, "notes", "waiting", { after: ["design"] }),
    task(36, "held", "waiting", { after: ["design"], paused: { step: { by: "alice", at_ms: ago(9) } } }),
    task(37, "dropped", "skipped", { after: ["impl"], finished_ms: ago(10) }),
    task(38, "gone", "cancelled", { after: ["impl"], finished_ms: ago(10) }),
    // Sent, and waiting for a free slot on its peer since: it has its bar, all of it a wait.
    task(39, "queued", "running", {
      after: ["design"], target: "w4", progress: { phase: "queued", text: "waiting for a free slot (1 task ahead)" },
      card: { peer: "w4", started_ms: ago(3), waits: [{ kind: "slot", since_ms: ago(3) }] },
    }),
  ].map((t) => ({ ...t, plan_run: { started_ms: ago(30) } })));
  await page.open();
  const said = (id) => {
    const r = page.row(id);
    return r.querySelector(".ptl-bar") ? null : r.querySelector(".ptl-label.ptl-not-started").textContent;
  };
  assert.deepEqual(Object.fromEntries(["docs", "review", "notes", "held", "dropped", "gone"].map((id) => [id, said(id)])), {
    docs: "Waiting for impl to finish",
    review: "Waiting for impl and docs to finish",
    notes: "Waiting to start",
    held: "Paused: alice paused it",
    dropped: "Skipped",
    gone: "Cancelled",
  });
  assert.equal(page.row("docs").textContent, "docsWaiting for impl to finish");
  assert.equal(page.row("docs").getAttribute("data-status"), "waiting");
  assert.match(rulesFor(".ptl-not-started"), /color: var\(--muted\)/);
  // Still, the line for now crosses their rows.
  assert.ok(page.rows().every((r) => r.querySelector(".ptl-now")?.style.left === "100%"));
  // One under way that only waits: its bar, waiting since it was sent, its wait striped on it.
  assert.equal(said("queued"), null);
  assert.deepEqual([page.bar("queued").getAttribute("data-status"), ...placeOf(page.bar("queued"))], ["waiting", 90, 10]);
  const wait = page.bar("queued").querySelector(".ptl-wait");
  assert.deepEqual([wait.getAttribute("data-wait"), ...placeOf(wait), wait.getAttribute("data-open")], ["slot", 0, 100, "true"]);
  assert.equal(page.label("queued").textContent, "Waiting · w4 · 3 min so far · waiting for a free slot for 3 min");
  page.box.remove();

  // The plan's wait: lines hold every step that hasn't started: they say what each waits
  // for, whether the issue is open, and one that waits for you.
  const waits = [
    { wait: "#1393", state: "waiting", text: "Waiting for #1393 (Plan view) to merge", open: true, by: { plan: 701, title: "Plan view", steps: 3, done: 1, failed: 0 } },
    { wait: "plan 698", state: "waiting", text: "Waiting for plan 698 (Layout) to finish and merge its pull requests" },
    { wait: "#1402", state: "blocked", text: "Waiting for you: #1402 (Old idea) was closed as not planned", open: false },
    { wait: "#1400", state: "met", text: "#1400 is done", open: false },
  ];
  const held = pageOf([
    task(41, "build", "waiting", {}),
    task(42, "check", "waiting", { after: ["build"] }),
  ].map((t) => ({ ...t, plan_run: { started_ms: ago(30), waits } })));
  await held.open();
  const holding = "Waiting for #1393 (open) and plan 698; Waiting for you: #1402 (Old idea) was closed as not planned";
  assert.deepEqual(held.rows().map((r) => r.querySelector(".ptl-not-started").textContent), [holding, holding]);
  assert.equal(held.timeline.querySelectorAll(".ptl-bar").length, 0, "nothing started");
  assert.deepEqual(held.timeline.querySelectorAll(".ptl-axis span").map((s) => s.textContent), [stamp(ago(30)), "Now"],
    "the plan has, waiting since");
  held.box.remove();

  // Its owner paused the plan.
  const paused = pageOf([task(51, "later", "waiting", { paused: { plan: { by: "alice", at_ms: ago(9) } } })]);
  await paused.open();
  assert.equal(paused.row("later").querySelector(".ptl-not-started").textContent, "Paused: alice paused the plan");
  paused.box.remove();

  // A carried task with no start still names the plan that did it. Follow its link in the
  // actual View graph dialog: it should keep Timeline selected, not jump to the Tasks list.
  mount(fs.readFileSync(path.join(ui, "index.html"), "utf8"), "dialog", 'id="graph-dialog"');
  const box = document.getElementById("graph-dialog-graph");
  box.clientWidth = 760;
  sandbox.state = { tasks: [
    task(61, "build", "done", {
      plan: 6, run: "r6", finished_ms: ago(90), card: { peer: "w1", started_ms: ago(120) },
    }),
    task(71, "build", "done", {
      resumes: "r6", carried_from: { plan: 6, run: "r6", task: 61 }, finished_ms: ago(60), card: { peer: "w1" },
    }),
  ] };
  sandbox.openPlanGraph(7, document.body);
  const tab = box.querySelector('[data-pg-view="timeline"]');
  await fire(tab, "click");
  assert.equal(box.querySelector(".ptl-bar"), null);
  const link = () => box.querySelector(".ptl-not-started a");
  assert.equal(link().textContent, "Done in plan 6, before this run");
  assert.equal(link().getAttribute("href"), "#plan-6");
  link().focus();
  sandbox.drawGraphDialog();
  assert.equal(document.activeElement, link(), "a live redraw keeps focus on the earlier plan's link");
  assert.ok((await fire(link(), "click")).defaultPrevented);
  assert.equal(document.activeElement, tab);
  assert.equal(tab.getAttribute("aria-checked"), "true");
  assert.match(document.getElementById("graph-dialog-h").textContent, /^Plan 6 /);
  assert.equal(box.querySelector(".ptl-label").textContent, "Done · w1 · 30 min");
}

const sections = { rows: rowsCases, bars: barsCases, now: nowCases, waiting: waitingCases };
const section = process.argv[2];
if (section) {
  assert.ok(sections[section], `unknown section ${section}`);
  Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
} else {
  const test = require("node:test");
  for (const [name, run] of Object.entries(sections)) test(name, run);
}
