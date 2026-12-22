// A task's live update redraws only its own card in Tasks (#3184), run by tests/ui.rs against a
// real agent on the performance fixture (e2e/perf/fixture.mjs) at ten times a busy boss's
// volume (500 finished tasks, #3505):
//
//   node tests/task-rows.test.cjs BASE TOKEN
//
// The whole page as a browser loads it (tests/whole-page.cjs), each request it sends answered
// by the agent at BASE, signed in with TOKEN. Once it has drawn the 500 tasks:
// - the page holds at most 5,000 elements: each Tasks group draws a page of its cards, with
//   Show more for the rest;
// - a task the agent says is running moves to Running, and each progress event of it after
//   that draws its card again, and only it: every other card in Tasks, and every element of the
//   list but that card's, stays the same element; a card that has the focus keeps it, and the
//   list keeps its scroll. The draw of a progress event takes at most 5 ms (its median) with
//   PROOFKIN_STRICT_LOAD_BUDGET set, as CI's `latency` job runs it alone in a release build; in
//   the suite, among other tests, at most 50 ms (#3184's long-task limit), which still catches a
//   progress event that draws the whole list again;
// - Show more draws the group's next page.
// Which cards ended today and which before depends on the time of day the fixture was written
// at: the test picks its task from the fixture's data, not the cards drawn, and checks nothing
// that depends on it.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { $, EventSource, context, document, idle, load, pageErrors, serveFrom, toasts, useVirtualClock } =
  require("./whole-page.cjs");

const MAX_ELEMENTS = 5000;
const STRICT = Boolean(process.env.PROOFKIN_STRICT_LOAD_BUDGET);
const MAX_DRAW_MS = STRICT ? 5 : 50;
const PROGRESS_EVENTS = 15;
const [base, token] = process.argv.slice(2);
assert.ok(base && token, "usage: node tests/task-rows.test.cjs BASE TOKEN");
serveFrom(base, token);
const clock = useVirtualClock(Date.now());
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
/** The cards of Tasks drawn, by key. */
function cards() {
  return new Map($("#task-list").querySelectorAll("[data-key]")
    .filter((n) => /^(task|plan):/.test(n.getAttribute("data-key")))
    .map((n) => [n.getAttribute("data-key"), n]));
}

let seq = 0;
/** The agent's event that task `t` is running with `text` as its progress. */
function running(t, text) {
  seq += 1;
  const { finished_ms: _, ...rest } = t;
  return { type: "task", seq, task: { ...rest, status: "running", progress: { text, since_ms: clock.now() } } };
}

(async () => {
  await load();
  seq = await vm.runInContext("stateRead", context);
  assert.ok(Number.isFinite(seq), `the page read the state's seq: ${seq}`);
  EventSource.last.open();
  EventSource.last.send({ type: "opened", seq }, "opened");
  await settled();
  await scrollTo($("#tasks-h").closest("section"));
  const tasks = vm.runInContext("state.tasks", context);
  assert.equal(tasks.length, 500);

  // A page of cards a group, the rest behind Show more: the page stays small.
  const drawn = cards();
  assert.ok(drawn.size > 0 && drawn.size < 100, `a page of cards a group, not ${drawn.size}`);
  const elements = document.querySelectorAll("*").length;
  const listed = $("#task-list").querySelectorAll("*").length;
  assert.ok(elements <= MAX_ELEMENTS,
    `at most ${MAX_ELEMENTS} elements on the page, not ${elements} (Tasks' list ${listed}; ${largest()})`);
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

  const times = [];
  for (let i = 1; i <= PROGRESS_EVENTS; i += 1) {
    const list = new Set(elementsOf($("#task-list")));
    const rows = cards();
    const old = rows.get(key);
    EventSource.last.send(running(task, `Running the checks, round ${i}`));
    const start = performance.now();
    const panes = context.flushRedraws();
    times.push(performance.now() - start);
    assert.ok(panes.includes("tasks"), `the event drew Tasks: ${panes}`);
    const now = cards();
    const card = now.get(key);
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
  times.sort((a, b) => a - b);
  const median = times[Math.floor(times.length / 2)];
  assert.ok(median <= MAX_DRAW_MS, `a progress event drawn in at most ${MAX_DRAW_MS} ms${STRICT ? "" : " (the suite's ceiling)"}, `
    + `not ${median.toFixed(2)} ms`);
  assert.deepEqual(toasts().filter((t) => t.includes("error")), [], "the page shows no error");
  assert.deepEqual(pageErrors.map(String), []);
  console.log(`ok: 500 tasks, ${drawn.size} cards drawn, ${elements} elements (Tasks' list ${listed}); a progress `
    + `event drawn in ${median.toFixed(2)} ms (budget ${MAX_DRAW_MS} ms; median of ${times.length}: ${times.map((t) => t.toFixed(2)).join(", ")})`);
  finished = true;
  process.exit(0);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
