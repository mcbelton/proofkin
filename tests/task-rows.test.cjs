// The whole page's element budget (#3184, #3595), run by tests/ui.rs against a real agent on
// the performance fixture (e2e/perf/fixture.mjs) at today's volume and ten times it:
//
//   node tests/task-rows.test.cjs SCALE BASE TOKEN
//
// After startup the whole document holds at most 5,000 elements, with closed dialogs and
// Settings unbuilt. At ten times today's volume (500 finished tasks, #3505), also check:
// - each Tasks group draws a page of its cards, with Show more for the rest;
// - a task the agent says is running moves to Running, and each progress event of it after
//   that draws its card again, and only it: every other card in Tasks, and every element of the
//   list but that card's, stays the same element; a card that has the focus keeps it, and the
//   list keeps its scroll. The draw of a progress event (its median) takes at most a multiple of
//   the time this machine takes for a fixed piece of work (tests/task-draw-budget.cjs, #5269) with
//   PROOFKIN_STRICT_LOAD_BUDGET set, as CI's `latency` job runs it alone in a release build; in
//   the suite, among other tests, at most 50 ms (#3184's long-task limit), which still catches a
//   progress event that draws the whole list again;
// - Tasks drawn whole keeps every card that says the same, and all in it (#5173);
// - Show more draws the group's next page.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { clock, checkFirstView, runWithAgent } = require("./perf-page.cjs");
const { drawBudget } = require("./task-draw-budget.cjs");
if (process.argv.length === 2) return runWithAgent(
  "the_first_view_keeps_its_element_budget_at_todays_volume",
  "a_tasks_progress_event_redraws_only_its_card_at_ten_times_todays_volume",
);
const { $, EventSource, answer, context, document, idle, load, pageErrors, serveFrom, toasts } =
  require("./whole-page.cjs");

const MAX_ELEMENTS = 5000;
const STRICT = Boolean(process.env.PROOFKIN_STRICT_LOAD_BUDGET);
const PROGRESS_EVENTS = 15;
const WORK_ROWS = 2000;
const [scale, base, token] = process.argv.slice(2);
assert.ok(["1", "10"].includes(scale) && base && token, "usage: node tests/task-rows.test.cjs SCALE BASE TOKEN");
serveFrom(base, token);
async function settled() {
  await idle();
  await clock.advance(350);
  await idle();
}
let finished = false;
process.on("exit", (code) => {
  if (code === 0 && !finished) {
    console.error("the test ended before its checks ran");
    process.exitCode = 1;
  }
});

// --write seeds the files, but only startPerfAgent also connects the fixture's peers and fills
// the in-memory feed. Include those in the agent's initial snapshot, before any script runs.
async function seedLiveState() {
  const { call, feedLines, scaledCounts } = await import("../e2e/perf/fixture.mjs");
  const state = await call({ origin: base, token }, "GET", "/api/state");
  const lines = feedLines(scaledCounts(Number(scale)).feed);
  const limit = state.feed_page.limit;
  state.feed = lines.slice(-limit).map((line, i) => ({
    ...line, kind: "system", id: lines.length - limit + i + 1, ts: clock.now() - (limit - i) * 1000,
  }));
  Object.assign(state.feed_page, { total: Math.min(lines.length, 500), next: "earlier" });
  for (const { name, trust, hello, messages = [], online = true } of require("../e2e/agent/peers.json").peers) {
    const peer = { name, id: name, short: name };
    state.trusted.push({ ...peer, ...trust, connected: online, shares: [] });
    if (!online) continue;
    const load = messages.find((m) => m.type === "load");
    state.peers.push({ ...peer, ...hello, load, machine: load?.machine, version: state.me.version });
  }
  answer("GET /api/state", state);
  return state.seq;
}

// The whole page has no layout: the Tasks section comes into view as the browser would say it.
const watched = new Map();
context.IntersectionObserver = class {
  constructor(callback) { this.callback = callback; }
  observe(node) { watched.set(node, this); }
  unobserve(node) { watched.delete(node); }
  disconnect() {
    for (const [node, observer] of watched) if (observer === this) watched.delete(node);
  }
};
async function scrollTo(node) {
  for (const [target, observer] of watched) observer.callback([{ target, isIntersecting: target === node }], observer);
  await settled();
}

/** Every element in `root`, itself included. */
function elementsOf(root) {
  return [root, ...root.querySelectorAll("*")];
}
/** The five largest parts of the page that have an id, each the innermost one that holds most of
 * its own elements, as the performance check names them (e2e/perf/perf.spec.mjs). */
function largest() {
  const withId = document.querySelectorAll("[id]").map((n) => [n, n.querySelectorAll("*").length]);
  const counts = new Map(withId);
  return withId
    .filter(([n, k]) => k >= 50 && !n.querySelectorAll("[id]").some((d) => counts.get(d) >= 0.8 * k))
    .sort((a, b) => b[1] - a[1])
    .slice(0, 5)
    .map(([n, k]) => `#${n.id}: ${k}`)
    .join(", ");
}

function elementBudget() {
  const elements = document.getElementsByTagName("*").length;
  const settings = document.querySelector("#settings");
  assert.ok(settings?.hidden, "Settings starts hidden");
  const dialogs = document.querySelectorAll("dialog");
  assert.ok(dialogs.length >= 66 && dialogs.every((d) => !d.open), "all dialogs start closed");
  // A template itself counts, but its content isn't in the document.
  const built = [settings, ...dialogs].filter((node) => node.querySelector(":not(template)") || node.textContent.trim());
  const problems = [];
  if (elements > MAX_ELEMENTS) problems.push(`over ${MAX_ELEMENTS} (${largest()})`);
  if (built.length) {
    const ids = built.slice(0, 5).map((node) => `#${node.id}`).join(", ");
    problems.push(`${built.length} bodies built in closed dialogs or Settings: ${ids}${built.length > 5 ? ", ..." : ""}`);
  }
  if (problems.length) assert.fail(`at scale ${scale}: ${elements} elements; ${problems.join("; ")}`);
  return elements;
}

/** The cards of Tasks drawn, by key. */
function cards() {
  return new Map($("#task-list").querySelectorAll("[data-key]")
    .filter((n) => /^(task|plan):/.test(n.getAttribute("data-key")))
    .map((n) => [n.getAttribute("data-key"), n]));
}

/** The ms of each of 15 rounds of a fixed piece of work, which tells this machine's speed: making,
 * filling and searching WORK_ROWS rows of the stand-in page's elements, never put on the page. */
function timeRunner() {
  return Array.from({ length: PROGRESS_EVENTS }, () => {
    const start = performance.now();
    const list = document.createElement("ul");
    for (let i = 0; i < WORK_ROWS; i += 1) {
      const row = document.createElement("li");
      row.setAttribute("class", "row");
      row.setAttribute("data-row", i);
      const label = document.createElement("span");
      label.textContent = `Row ${i}`;
      row.append(label, " of the fixed work");
      list.append(row);
    }
    const found = list.querySelectorAll("li.row span").length;
    const ms = performance.now() - start;
    assert.equal(found, WORK_ROWS);
    return ms;
  });
}

/** Counts the cards the page makes, a plan's or a task's, from here on. */
function countMade() {
  const count = { made: 0 };
  for (const name of ["taskNode", "planNode"]) {
    const make = context[name];
    context[name] = (...args) => {
      count.made += 1;
      return make(...args);
    };
  }
  return count;
}

let seq = 0;
/** The agent's event that task `t` is running with `text` as its progress. */
function running(t, text) {
  seq += 1;
  const { finished_ms: _, ...rest } = t;
  return { type: "task", seq, task: { ...rest, status: "running", progress: { text, since_ms: clock.now() } } };
}

(async () => {
  seq = await seedLiveState();
  // Run frames on the page's virtual clock. Between the first draws, type into the
  // composer and deliver a newer version of a task on the first page.
  const frames = [];
  const panes = () => [
    $("#feed .sys") && "feed", $("#peer-list .peer") && "peers", cards().size && "tasks",
  ].filter(Boolean).join(" ");
  const id = scale === "1" ? 354 : 2708;
  context.requestAnimationFrame = (draw) => context.setTimeout(() => {
    const before = panes();
    draw(clock.now());
    const after = panes();
    if (before === after) return;
    frames.push(`${before} -> ${after}`);
    if (after !== "feed peers") return;
    $("#chat-input").focus();
    $("#chat-input").value = "Draft while loading";
    const tasks = vm.runInContext("state.tasks", context);
    EventSource.last.open();
    EventSource.last.send({ type: "opened", seq }, "opened");
    EventSource.last.send({
      type: "tasks", seq: ++seq,
      tasks: tasks.map((t) => t.id === id ? { ...t, title: "Updated during first draw" } : t),
    });
  }, 0);
  context.cancelAnimationFrame = context.clearTimeout;
  // A null check can hide missing wiring. During startup, record even lookups that
  // don't throw when a form or setting is still in a detached template.
  const deferred = new Set(document.querySelectorAll("template")
    .flatMap((template) => template.content.querySelectorAll("[id]").map((node) => node.id)));
  const early = new Set();
  const byId = document.getElementById;
  document.getElementById = (id) => {
    const node = byId(id);
    if (!node && deferred.has(id)) early.add(id);
    return node;
  };
  await load();
  const read = await vm.runInContext("stateRead", context);
  assert.ok(Number.isFinite(read), `the page read the state's seq: ${read}`);
  await settled();
  document.getElementById = byId;
  assert.deepEqual([...early], [], "startup looked for controls before first use");
  const tasks = vm.runInContext("state.tasks", context);
  assert.equal(tasks.length, scale === "1" ? 56 : 500);
  assert.deepEqual(pageErrors.map(String), []);
  assert.deepEqual(toasts().filter((t) => t.includes("error")), [], "the page shows no error");
  assert.ok($("#feed .sys") && $("#peer-list .peer") && cards().size, "the first view drew the fixture");
  assert.deepEqual(frames, ["feed -> feed peers", "feed peers -> feed peers tasks"],
    "the browser gets a turn after the feed and again after the peers");
  assert.match(cards().get(`task:${id}`).textContent, /Updated during first draw/);
  assert.equal(document.activeElement, $("#chat-input"));
  assert.equal($("#chat-input").value, "Draft while loading");
  const elements = elementBudget();
  checkFirstView(scale, { live: true });
  if (scale === "1") {
    // Even hidden elements count. Prove the exact cutoff with the same document and check.
    const extra = Array.from({ length: 5001 - elements }, () => {
      const span = document.createElement("span");
      span.hidden = true;
      return span;
    });
    document.body.append(...extra.slice(1));
    assert.equal(elementBudget(), 5000);
    document.body.append(extra[0]);
    assert.throws(elementBudget, /5001 elements; over 5000/);
    for (const span of extra) span.remove();
    console.log(`ok: ${tasks.length} tasks, ${elements} elements after load`);
    finished = true;
    process.exit(0);
  }
  await scrollTo($("#tasks-h").closest("section"));

  // A page of cards a group, the rest behind Show more: the page stays small.
  const drawn = cards();
  assert.equal(drawn.size, 12, "four cards in each open group");
  const listed = $("#task-list").querySelectorAll("*").length;
  const afterScroll = document.getElementsByTagName("*").length;
  assert.ok(afterScroll <= MAX_ELEMENTS,
    `at most ${MAX_ELEMENTS} elements with Tasks in view, not ${afterScroll} (Tasks' list ${listed}; ${largest()})`);
  const more = $("#task-list .window-more:not([hidden])");
  assert.ok(more, "a group with more cards than it draws shows Show more");
  const group = $(`#${more.getAttribute("aria-controls")}`);
  const before = group.children.filter((n) => n.hasAttribute("data-key")).length;
  more.click();
  const after = group.children.filter((n) => n.hasAttribute("data-key")).length;
  assert.ok(after > before, `Show more draws the next page: ${before} then ${after}`);

  // A task on its own, from the fixture's data, the agent says is running: it moves to Running,
  // where it is drawn, whichever cards its group drew before (none of the fixture's runs).
  const task = [...tasks].reverse().find((t) => t.plan == null);
  assert.ok(task, "the fixture has a task on its own");
  const key = `task:${task.id}`;
  EventSource.last.send(running(task, "Reading the code"));
  await settled();
  const moved = cards().get(key);
  assert.ok(moved, `task ${task.id} is drawn as it runs`);
  assert.equal(moved.closest("#task-group-running"), moved.parentNode, "the running task is in Running");
  assert.match(moved.textContent, /Reading the code/);

  // Another card keeps the focus, and the list its scroll, through the progress events.
  const other = [...cards().entries()].find(([k]) => k !== key)[1];
  const focus = other.querySelector("button, a[href], summary, input") ?? other;
  focus.focus();
  $("#task-list").scrollTop = 120;

  const runner = timeRunner();
  const times = [];
  const made = [];
  const redrawn = [];
  const count = countMade();
  for (let i = 1; i <= PROGRESS_EVENTS; i += 1) {
    const list = new Set(elementsOf($("#task-list")));
    const rows = cards();
    const old = rows.get(key);
    count.made = 0;
    EventSource.last.send(running(task, `Running the checks, round ${i}`));
    const start = performance.now();
    const panes = context.flushRedraws();
    times.push(performance.now() - start);
    made.push(count.made);
    assert.ok(panes.includes("tasks"), `the event drew Tasks: ${panes}`);
    const now = cards();
    const card = now.get(key);
    redrawn.push([...now.values()].filter((node) => !list.has(node)).length);
    assert.match(card.textContent, new RegExp(`Running the checks, round ${i}`), "the card says the latest progress");
    assert.deepEqual([...now.keys()], [...rows.keys()], "the same cards, in the same order");
    for (const [k, node] of rows) if (k !== key) assert.equal(now.get(k), node, `card ${k} is the same element`);
    // Only the card's own elements are new, and only its old ones went.
    const fresh = elementsOf($("#task-list")).filter((n) => !list.has(n));
    assert.ok(fresh.length > 0 && fresh.every((n) => card.contains(n)), `only the card's elements are new: ${fresh.length}`);
    const kept = new Set(elementsOf($("#task-list")));
    const gone = [...list].filter((n) => !kept.has(n));
    assert.ok(gone.every((n) => old.contains(n)), "only the card's old elements went");
    assert.equal(document.activeElement, focus, "the focus stays where it was");
    assert.equal($("#task-list").scrollTop, 120, "and the list keeps its scroll");
  }
  // Drawn whole, the cards say the same: each stays the same element, with all in it (#5173).
  const whole = [cards(), elementsOf($("#task-list"))];
  context.renderTasks();
  assert.deepEqual([...cards().keys()], [...whole[0].keys()]);
  for (const [k, node] of whole[0]) assert.equal(cards().get(k), node, `card ${k} stays as Tasks is drawn whole`);
  const still = elementsOf($("#task-list"));
  assert.ok(still.length === whole[1].length && still.every((n, i) => n === whole[1][i]), "and every element in it");
  assert.equal(document.activeElement, focus, "the focus stays where it was");
  const budget = drawBudget({ draws: times, runner, made, drawn: redrawn, strict: STRICT });
  assert.ok(budget.ok, `${budget.problems.join("; ")}: ${budget.report}`);
  assert.deepEqual(toasts().filter((t) => t.includes("error")), [], "the page shows no error");
  assert.deepEqual(pageErrors.map(String), []);
  console.log(`ok: 500 tasks, ${drawn.size} cards drawn, ${elements} elements (Tasks' list ${listed}); ${budget.report}`);
  finished = true;
  process.exit(0);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
