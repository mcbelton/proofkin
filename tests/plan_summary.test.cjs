// Cases for the plan view's summary strip (ui/plan-summary.js, #1399), over a running plan's
// graph (ui/plan-graph.js), run by tests/ui.rs one section at a time in node: the scripts are
// loaded after app.js's functions (tests/app-loader.cjs), as the page loads them, on the small
// fake page of tests/fake-page.cjs. Each prints "ok: <section>".
// - `segments`: one segment per step in plan order, colored by its status as the cards'
//   stripes are, with its status's icon, and named with its step and status in words; Tab
//   goes to one and the arrow keys, Home and End move along them; a click goes to its step's
//   card, opening its folded part, from the table too; drawn again as the plan moves on, the
//   segments change in place and keep the focus; no strip over other graphs;
// - `counts`: the steps counted by status, each with its swatch, the running steps with where
//   they run, and when the plan started, or how long it took;
// - `waits`: the plan's wait: lines as chips: the issue or plan each waits for, whether it is
//   open and the plan that works on it with its progress, and what became of the others.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, fire } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, setTimeout, clearTimeout, console });
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-graph.js"]) {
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

/// `tasks` drawn as a running plan's graph, as of NOW, in a new box 760 px wide: `show(list)`
/// draws it again there; the strip's box, its segments, a step's segment and card, and a
/// part's header.
function pageOf(tasks, { resumedIn = null } = {}) {
  const box = new Element("div");
  box.clientWidth = 760;
  document.body.append(box);
  const show = (list) => G.show(box, G.fromTasks(list, { resumedIn }), {
    label: "Plan 7", now: NOW, onActivate: () => {}, actionLabel: "Show its task",
  });
  show(tasks);
  const segs = () => box.querySelectorAll(".psum-seg");
  return {
    box,
    show,
    strip: box.querySelector(".pg-summary"),
    segs,
    seg: (id) => segs().find((b) => b.getAttribute("data-step") === id),
    card: (id) => box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === id),
    part: (key) => box.querySelectorAll(".pg-part-toggle").find((t) => t.getAttribute("data-part") === key),
  };
}

/// The bodies of app.css's rules for `selector` (one of a rule's selectors), joined.
function rulesFor(selector) {
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  return [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)]
    .filter(([, sels]) => sels.split(",").map((s) => s.trim()).includes(selector))
    .map(([, , body]) => body.trim()).join(" ");
}

/// A plan of three parts: pull request step ship-1 with the steps that lead to it, ship-2 with
/// its own, then a sign-off; part 1 runs, so parts 2 and 3 are folded.
function threeParts() {
  return [
    task(1, "design", "done", { finished_ms: ago(40), card: { peer: "w1", started_ms: ago(50) } }),
    task(2, "impl", "running", {
      after: ["design"], target: "w2", shape: { apply: "design" },
      progress: { phase: "running", text: "editing src/lib.rs", attempt: 2, attempts: 3 },
      card: { peer: "w2", started_ms: ago(14), attempt: 1, attempts: 3 },
    }),
    task(3, "ship-1", "waiting", { after: ["impl"], pull_request: true }),
    task(4, "docs", "waiting", { after: ["ship-1"] }),
    task(5, "review", "waiting", { after: ["docs"] }),
    task(6, "ship-2", "waiting", { after: ["review"], pull_request: true }),
    task(7, "signoff", "waiting", { after: ["ship-2"], approval: true, target: "carol" }),
  ];
}

async function segmentsCases() {
  // The page loads the strip's script before the plan graph's, which draws it.
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const loaded = (file) => index.indexOf(`<script src="/${file}?v={{version}}" defer></script>`);
  assert.ok(loaded("plan-summary.js") > 0 && loaded("plan-summary.js") < loaded("plan-graph.js"), "plan-summary.js loads before plan-graph.js");

  const page = pageOf(threeParts());
  const { box, segs, seg, card, part } = page;
  assert.ok(!page.strip.hidden, "a running plan's graph has its summary strip");
  assert.equal(box.querySelector(".pg").firstElementChild, page.strip, "over the graph and its tools");
  // One segment per step, in plan order, with its step's status...
  assert.deepEqual(segs().map((b) => [b.getAttribute("data-step"), b.getAttribute("data-status")]), [
    ["design", "done"], ["impl", "running"], ["ship-1", "waiting"], ["docs", "waiting"], ["review", "waiting"],
    ["ship-2", "waiting"], ["signoff", "waiting"],
  ]);
  // ... named with its step and its status in words, as its card says it, and so is its tooltip.
  assert.deepEqual(segs().map((b) => b.getAttribute("aria-label")), [
    "Step design: Done on w1 in 10 min",
    "Step impl: Running on w2 for 14 min, attempt 2 of 3",
    "Step ship-1: Waiting for impl to finish",
    "Step docs: Waiting for ship-1 to finish",
    "Step review: Waiting for docs to finish",
    "Step ship-2: Waiting for review to finish",
    "Step signoff: Waiting for ship-2 to finish",
  ]);
  for (const b of segs()) {
    assert.deepEqual([b.localName, b.getAttribute("type"), b.getAttribute("title")], ["button", "button", b.getAttribute("aria-label")]);
    assert.equal(b.querySelector(".psum-icon").getAttribute("aria-hidden"), "true", "its icon is aria-hidden: its name says it");
  }
  // Its status's icon, as its card draws it, so a status never shows by color alone.
  const icon = (node, cls) => node.querySelector(`${cls} path`).getAttribute("d");
  for (const id of ["design", "impl", "ship-1"]) assert.equal(icon(seg(id), ".psum-icon"), icon(card(id), ".pg-icon"), id);
  assert.equal(new Set(["design", "impl", "ship-1"].map((id) => icon(seg(id), ".psum-icon"))).size, 3);
  // Colored by its status as the cards' stripes are: done green, failed red, running in the
  // accent, paused and cancelled amber, resumed teal, skipped gray; one that hasn't started
  // is only outlined.
  for (const [status, token] of [
    ["done", "--success"], ["failed", "--danger"], ["running", "--accent"], ["paused", "--warn"], ["resumed", "--info"],
    ["skipped", "--muted"], ["cancelled", "--warn"],
  ]) {
    assert.ok(rulesFor(`.psum-seg[data-status="${status}"]`).includes(`background: var(${token})`), `a ${status} segment is ${token}`);
    assert.ok(rulesFor(`.pg-node[data-status="${status}"] .pg-bar`).includes(`fill: var(${token})`), `as a ${status} card's stripe is`);
  }
  assert.equal(rulesFor('.psum-seg[data-status="waiting"]'), "");
  assert.match(rulesFor(".psum-seg"), /border: 1px solid var\(--muted\); border-radius: 4px; background: var\(--surface\)/);
  // Each a target of 24 px at least (WCAG 2.5.8).
  assert.match(rulesFor(".psum-segs"), /minmax\(24px, 1fr\)/);
  assert.match(rulesFor(".psum-seg"), /min-width: 24px; height: 24px/);

  // Tab goes to one segment, the first to start with; the arrow keys, Home and End move along
  // them, and Tab then goes to the one they moved to.
  const toolbar = page.strip.querySelector('[role="toolbar"]');
  assert.equal(toolbar.getAttribute("aria-label"), "Go to a step");
  const tabbable = () => segs().filter((b) => b.getAttribute("tabindex") === "0").map((b) => b.getAttribute("data-step"));
  assert.deepEqual(tabbable(), ["design"]);
  assert.ok(segs().slice(1).every((b) => b.getAttribute("tabindex") === "-1"));
  const press = async (key) => {
    const event = await fire(document.activeElement, "keydown", { key });
    return [document.activeElement.getAttribute("data-step"), event.defaultPrevented];
  };
  seg("design").focus();
  assert.deepEqual(await press("ArrowRight"), ["impl", true]);
  assert.deepEqual(tabbable(), ["impl"]);
  assert.deepEqual(await press("End"), ["signoff", true]);
  assert.deepEqual(await press("ArrowRight"), ["signoff", true], "nothing after the last");
  assert.deepEqual(await press("Home"), ["design", true]);
  assert.deepEqual(await press("ArrowLeft"), ["design", true], "nothing before the first");
  assert.deepEqual(await press("Tab"), ["design", false], "Tab is the page's");
  assert.deepEqual(tabbable(), ["design"]);

  // A click on a segment (or Enter, as on any button) goes to its step: its folded part opens,
  // as its header would open it, and its card takes the focus.
  assert.deepEqual(["ship-1", "ship-2", "*"].map((k) => part(k).getAttribute("aria-expanded")), ["true", "false", "false"]);
  assert.equal(card("review"), undefined, "part 2 is folded while part 1 runs");
  await fire(seg("review"), "click");
  assert.deepEqual(["ship-1", "ship-2", "*"].map((k) => part(k).getAttribute("aria-expanded")), ["true", "true", "false"]);
  assert.equal(document.activeElement, card("review"));
  assert.deepEqual(tabbable(), ["review"], "Tab goes back to its segment");
  // One in an open part: its card takes the focus.
  await fire(seg("impl").querySelector("path"), "click");
  assert.equal(document.activeElement, card("impl"));
  // From the table, the graph shows again.
  await fire(box.querySelectorAll('[role="radio"]').find((r) => r.textContent === "Table"), "click");
  assert.ok(box.querySelector(".pg-canvas").hidden);
  await fire(seg("signoff"), "click");
  assert.ok(!box.querySelector(".pg-canvas").hidden, "the graph shows");
  assert.equal(part("*").getAttribute("aria-expanded"), "true");
  assert.equal(document.activeElement, card("signoff"));

  // Drawn again as the plan moves on, each segment keeps its button, and the focus, with its
  // step's new status and words; the parts it opened stay open.
  const before = segs();
  seg("ship-1").focus();
  const moved = threeParts();
  moved[1] = { ...moved[1], status: "done", finished_ms: ago(1), progress: undefined };
  moved[2] = { ...moved[2], status: "running", target: "w3", card: { peer: "w3", started_ms: ago(1) } };
  page.show(moved);
  assert.ok(segs().every((b, i) => b === before[i]), "the same buttons");
  assert.equal(document.activeElement, seg("ship-1"));
  assert.deepEqual(["impl", "ship-1"].map((id) => [seg(id).getAttribute("data-status"), seg(id).getAttribute("aria-label")]), [
    ["done", "Step impl: Done on w2 in 13 min"], ["running", "Step ship-1: Running on w3 for 1 min"],
  ]);
  assert.equal(icon(seg("ship-1"), ".psum-icon"), icon(card("ship-1"), ".pg-icon"), "its new status's icon");
  assert.notEqual(icon(seg("ship-1"), ".psum-icon"), icon(seg("signoff"), ".psum-icon"), "no longer the waiting one");
  assert.deepEqual(["ship-2", "*"].map((k) => part(k).getAttribute("aria-expanded")), ["true", "true"]);
  // A step added: the segments are made again, and the focused one's step keeps the focus.
  page.show([...moved, task(8, "notes", "waiting", { after: ["signoff"] })]);
  assert.equal(segs().length, 8);
  assert.notEqual(seg("ship-1"), before[2]);
  assert.equal(document.activeElement, seg("ship-1"));
  assert.deepEqual(tabbable(), ["signoff"], "and Tab its segment");
  box.remove();

  // Only a running plan's graph has one: not the plan editor's, nor a saved run's.
  const other = new Element("div");
  document.body.append(other);
  G.show(other, G.fromText("a @w:app one\nb after a @w:app two"), { label: "Plan" });
  assert.ok(other.querySelector(".pg-summary").hidden);
  assert.equal(other.querySelectorAll(".psum-seg").length, 0);
  G.show(other, G.fromSteps([{ id: "a", kind: "model", status: "done" }]), { label: "Run" });
  assert.ok(other.querySelector(".pg-summary").hidden);
  other.remove();
}

function countsCases() {
  const start = ago(65);
  const tasks = [
    task(11, "a", "done", { finished_ms: ago(50), card: { peer: "w1", started_ms: ago(60) } }),
    task(12, "b", "done", { after: ["a"], finished_ms: ago(40), card: { peer: "w1", started_ms: ago(50) } }),
    task(13, "c", "running", { after: ["b"], target: "w2", progress: { phase: "running", text: "editing" }, card: { peer: "w2", started_ms: ago(5) } }),
    task(14, "d", "running", {
      after: ["b"], squad: "qa", target: "qa1", progress: { phase: "checking", text: "running check test" },
      card: { peer: "qa1", started_ms: ago(3) },
    }),
    // Running, but only waiting for a free slot on its peer: waiting, as its card says.
    task(15, "e", "running", { after: ["b"], target: "w4", progress: { phase: "queued", text: "waiting for a free slot" } }),
    task(16, "f", "waiting", { after: ["c"] }),
    // Its peer is paused.
    task(17, "g", "waiting", { after: ["b"], progress: { phase: "peer_paused", text: "w1 is paused" } }),
    task(18, "h", "failed", { after: ["b"], card: { failure: "check lint failed" } }),
    task(19, "i", "skipped", { after: ["h"] }),
    task(20, "j", "cancelled", { after: ["b"] }),
    // Failed here, and run again by plan 30.
    task(21, "k", "failed", { after: ["b"] }),
  ];
  const run = (more) => tasks.map((t) => ({ ...t, plan_run: { started_ms: start, ...more } }));
  const page = pageOf(run({}), { resumedIn: (t) => (t.step === "k" ? 30 : null) });
  // The steps counted by status, in words, worst first, as the parts' headers count them.
  const counts = page.box.querySelector(".psum-counts");
  assert.equal(counts.getAttribute("aria-label"), "Steps by status");
  assert.deepEqual(counts.children.map((li) => [li.getAttribute("data-status"), li.textContent]), [
    [null, "11 steps"], ["failed", "1 failed"], ["paused", "1 paused"], ["running", "2 running"], ["waiting", "2 waiting"],
    ["resumed", "1 resumed"], ["cancelled", "1 cancelled"], ["skipped", "1 skipped"], ["done", "2 done"],
  ]);
  // As many as the segments of each status, each count with its segments' swatch and icon.
  for (const li of counts.children.slice(1)) {
    const status = li.getAttribute("data-status");
    const of = page.segs().filter((b) => b.getAttribute("data-status") === status);
    assert.equal(li.textContent, `${of.length} ${status}`);
    const swatch = li.querySelector(".psum-swatch");
    assert.deepEqual([swatch.getAttribute("data-status"), swatch.getAttribute("aria-hidden")], [status, "true"]);
    assert.equal(swatch.querySelector("path").getAttribute("d"), of[0].querySelector("path").getAttribute("d"), status);
    assert.ok(rulesFor(`.psum-swatch[data-status="${status}"]`) === rulesFor(`.psum-seg[data-status="${status}"]`), `a ${status} swatch looks like its segments`);
  }
  // The running steps, with where they run: a squad step on its member.
  const running = page.box.querySelector(".psum-running");
  assert.equal(running.textContent, "Running: c on w2, d on qa1");
  assert.deepEqual(running.querySelectorAll(".mono").map((s) => s.textContent), ["c", "d"]);
  // When it started.
  const time = page.box.querySelector(".psum-time");
  assert.deepEqual([time.hidden, time.textContent, time.getAttribute("title")], [false, `Started ${stamp(start)}`, null]);
  // Once it ended, how long it took, with when it started and ended as its title.
  page.show(run({ ended_ms: start + 65 * 60_000 }).map((t) => (["running", "waiting"].includes(t.status)
    ? { ...t, status: "done", progress: undefined } : t)));
  assert.equal(time.textContent, "Took 1 h 5 min");
  assert.equal(time.getAttribute("title"), `Started ${stamp(start)}, ended ${stamp(start + 65 * 60_000)}`);
  assert.ok(running.hidden && running.textContent === "", "nothing runs");
  assert.deepEqual(counts.children.map((li) => li.textContent), ["11 steps", "1 failed", "1 resumed", "1 cancelled", "1 skipped", "7 done"]);
  page.box.remove();
  // From an agent that keeps no plan_run yet: when its first step's task started, as its
  // card's title says; counts that agree.
  const older = pageOf([task(31, "only", "running", { started_ms: ago(9), card: { peer: "w1", started_ms: ago(9) } })]);
  assert.equal(older.box.querySelector(".psum-time").textContent, `Started ${stamp(ago(9))}`);
  assert.deepEqual(older.box.querySelector(".psum-counts").children.map((li) => li.textContent), ["1 step", "1 running"]);
  assert.equal(older.box.querySelector(".psum-running").textContent, "Running: only on w1");
  assert.ok(older.box.querySelector(".psum-waits").hidden, "no wait: lines");
  older.box.remove();
}

function waitsCases() {
  const waits = [
    { wait: "#1393", state: "waiting", text: "Waiting for #1393 (Plan view) to merge", open: true, by: { plan: 701, title: "Plan view", steps: 3, done: 1, failed: 0 } },
    { wait: "acme/app#12", state: "waiting", text: "Waiting for acme/app#12" },
    {
      wait: "plan 698", state: "waiting", text: "Waiting for plan 698 (Layout) to finish and merge its pull requests",
      by: { plan: 698, title: "Layout", steps: 19, done: 5, failed: 1 },
    },
    { wait: "#1402", state: "blocked", text: "Waiting for you: #1402 (Old idea) was closed as not planned", open: false },
    { wait: "#1400", state: "met", text: "#1400 is done", open: false },
    { wait: "#1401", state: "dropped", text: "Started without waiting for #1401" },
  ];
  const held = (lines) => [
    task(51, "build", "waiting", { plan_run: { started_ms: ago(30), waits: lines } }),
    task(52, "check", "waiting", { after: ["build"], plan_run: { started_ms: ago(30), waits: lines } }),
  ];
  const page = pageOf(held(waits));
  const box = page.box.querySelector(".psum-waits");
  const list = box.querySelector(".psum-chips");
  assert.ok(!box.hidden);
  assert.equal(document.getElementById(list.getAttribute("aria-labelledby")).textContent, "Waits for");
  // A chip per wait: line, in the plan's order: the issue or plan it waits for, whether the
  // issue is open (once GitHub said), and the plan that works on it with its progress (for a
  // wait on a plan, that plan's own); one that waits for you, one met and one its owner
  // started the plan without say so.
  assert.deepEqual(list.children.map((c) => [c.getAttribute("data-state"), c.textContent]), [
    ["waiting", "#1393 · open · plan 701 (Plan view) works on it: 1/3 done"],
    ["waiting", "acme/app#12"],
    ["waiting", "plan 698 · Layout: 5/19 done, 1 failed"],
    ["blocked", "#1402 · closed · waits for you"],
    ["met", "#1400 · closed · done"],
    ["dropped", "#1401 · not waited for"],
  ]);
  // What each waits for leads it, apart; the agent's own sentence is its tooltip.
  assert.deepEqual(list.children.map((c) => c.querySelector(".psum-wait").textContent), ["#1393", "acme/app#12", "plan 698", "#1402", "#1400", "#1401"]);
  assert.deepEqual(list.children.map((c) => c.getAttribute("title")), waits.map((w) => w.text));
  // The steps they hold say the same as their cards.
  assert.equal(page.seg("build").getAttribute("aria-label"),
    "Step build: Waiting for #1393 (open), acme/app#12 and plan 698; Waiting for you: #1402 (Old idea) was closed as not planned");
  // Tinted by how each stands, never by color alone: its words say it.
  for (const [state, token] of [["waiting", "--info-soft"], ["blocked", "--warn-soft"], ["met", "--success-soft"]]) {
    assert.ok(rulesFor(`.psum-chip[data-state="${state}"]`).includes(`background: var(${token})`), state);
  }
  // As the plan moves on: #1393 merged, so its chip says it is closed and done.
  page.show(held(waits.map((w) => (w.wait === "#1393" ? { wait: "#1393", state: "met", text: "#1393 is done", open: false } : w))));
  assert.deepEqual([list.children[0].getAttribute("data-state"), list.children[0].textContent], ["met", "#1393 · closed · done"]);
  assert.equal(list.children.length, 6);
  // A wait for an overlap that ended before the plan it was for did (#4172) doesn't say that
  // plan is done.
  const over = "plan 698's pull request #5 merged; its remaining step `live` changes no files";
  page.show(held([{ wait: "plan 698", state: "met", text: `No longer waits for plan 698: ${over}`, why: over }]));
  assert.equal(list.children[0].textContent, "plan 698 · wait over");
  // A plan without wait: lines has no chips.
  page.show(held([]));
  assert.ok(box.hidden);
  assert.equal(list.children.length, 0);
  page.box.remove();
}

const sections = { segments: segmentsCases, counts: countsCases, waits: waitsCases };
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
