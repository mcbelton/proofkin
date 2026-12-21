// A step's activity log in the web UI (#2783): its card shows the latest 3 events, newest last,
// while it runs and after it ended, with an Activity… button that opens the whole log by round
// and attempt. Only the newest attempt starts open, showing its newest 20 lines, its earlier
// ones folded behind a control that counts them and those left out over the 200-line cap; an
// older attempt folds to its summary. Drawn again as the log grows, the dialog keeps the folds
// you opened and the one you were on, with no live region; closed, the focus goes back to the
// button, found again on its redrawn card. app.js's taskNode and the dialog run on the small
// fake page of tests/fake-page.cjs. tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");

const sandbox = Object.assign(loadApp({},
  statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("let activityShown"),
  statement("const ACTIVITY_OPEN_LINES"), statement("const ACTIVITY_MAX_LINES")), {
  document, Node, HTMLElement: Element,
  toast: () => {},
  state: { tasks: [], runs: [] },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "5 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
});
mount(index, "dialog", 'id="activity-dialog"');
document.body.append(sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
$("#activity-close").addEventListener("click", () => $("#activity-dialog").close());

// ---------- the log ----------
const line = (at, text, more = {}) => ({ at_ms: at, kind: "command", text, ...more });
/** Attempt `attempt`'s lines, numbered from `from`. */
const lines = (count, from = 1) => Array.from({ length: count }, (_, i) => line(1000 + from + i, `edited src/file-${from + i}.rs (+1/−0)`, { kind: "edit" }));
const older = {
  attempt: 1, peer: "w1", started_ms: 100, summary: "5 edits, 1 check failed", left_out: 0,
  lines: [...lines(4), line(1005, "check test failed", { kind: "check", ok: false })],
};
const newest = {
  attempt: 2, peer: "w1", started_ms: 2000, summary: "200 edits, 1 command", left_out: 30,
  lines: [...lines(199, 2001), line(9000, "ran `cargo test`: ok", { ok: true })],
};
const latest = newest.lines.slice(-3);
const step = (more) => ({
  id: 7, step: "build", plan: 3, provider: "copilot", target: "w1:app", started_ms: 1,
  card: { activity: { latest, rounds: [older, newest] } }, ...more,
});
const texts = (nodes) => nodes.map((n) => n.textContent);

// ---------- the card ----------
const running = sandbox.taskNode(step({ status: "running", progress: { phase: "checking", text: "running check test" } }));
const shown = running.querySelector(".step-log-latest");
assert.equal(shown.getAttribute("aria-label"), "Latest activity of step build");
assert.deepEqual(texts(shown.querySelectorAll("li")), [
  "T3198edited src/file-2198.rs (+1/−0)", "T3199edited src/file-2199.rs (+1/−0)", "T9000✓ran `cargo test`: ok",
]);
// How it ended is in its words: the mark is only for the eye.
assert.equal(shown.querySelector(".activity-mark").getAttribute("aria-hidden"), "true");
const button = running.querySelector("button[data-activity]");
assert.equal(button.textContent, "Activity…");
assert.equal(button.getAttribute("aria-label"), "Activity log of step build");
// It stays once the step ended, and says a failure as one.
const failedLatest = [line(5, "check test failed", { kind: "check", ok: false })];
const ended = sandbox.taskNode(step({ status: "failed", finished_ms: 9, card: { activity: { latest: failedLatest, rounds: [] } } }));
assert.equal(ended.querySelector(".activity-line").className, "activity-line failed");
assert.equal(ended.querySelector(".activity-mark").textContent, "✗");
assert.ok(ended.querySelector("button[data-activity]"));
// Before it logged anything, nothing shows.
assert.equal(sandbox.taskNode(step({ status: "running", card: {} })).querySelector(".step-log"), null);
assert.equal(sandbox.taskNode(step({ status: "running", card: undefined })).querySelector(".step-log"), null);

// ---------- the dialog ----------
async function dialogCases() {
  sandbox.state.tasks = [step({ status: "running" })];
  document.body.append(running);
  await fire(button, "click");
  const dialog = $("#activity-dialog");
  const body = $("#activity-body");
  assert.ok(dialog.open);
  assert.equal(document.activeElement, body);
  assert.equal($("#activity-h").textContent, "Activity of step build");
  const rounds = () => body.querySelectorAll(".activity-round");
  // Newest first: its title, what it did in a line, open.
  const [last, first] = rounds();
  const summary = (round) => texts(round.querySelector("summary").children);
  assert.deepEqual(summary(last), ["Attempt 2 · on w1 · started T2000", "200 edits, 1 command"]);
  assert.ok(last.open);
  // Its newest 20 lines show; the 180 before them fold behind a control that counts them and
  // the 30 left out.
  const recent = last.querySelectorAll(".activity-lines").at(-1).querySelectorAll("li");
  assert.equal(recent.length, 20);
  assert.equal(recent.at(-1).textContent, "T9000✓ran `cargo test`: ok");
  const earlier = last.querySelector(".activity-earlier");
  assert.ok(!earlier.open);
  assert.equal(earlier.querySelector("summary").textContent,
    "Show 180 earlier lines (30 older lines left out: each attempt keeps its newest 200)");
  assert.equal(earlier.querySelectorAll("li").length, 180);
  // The older attempt folds to its summary.
  assert.deepEqual(summary(first), ["Attempt 1 · on w1 · started T100", "5 edits, 1 check failed"]);
  assert.ok(!first.open);
  assert.equal(first.querySelectorAll("li").length, 5);
  assert.equal(first.querySelector(".activity-earlier"), null);
  // Nothing in it announces each edit.
  assert.deepEqual(dialog.querySelectorAll("[aria-live]"), []);

  // You open the older attempt and stay on it; the log grows: drawn again, it keeps both.
  first.open = true;
  await fire(first, "toggle");
  first.querySelector("summary").focus();
  const grown = { ...newest, lines: [...newest.lines.slice(1), line(9100, "pushed abc123 to work/build", { kind: "push" })] };
  sandbox.state.tasks = [step({ status: "running", card: { activity: { latest, rounds: [older, grown] } } })];
  sandbox.drawActivityDialog();
  const [last2, first2] = rounds();
  assert.notEqual(first2, first, "drawn again");
  assert.ok(first2.open);
  assert.ok(last2.open);
  assert.equal(document.activeElement, first2.querySelector("summary"));
  assert.equal(last2.querySelectorAll(".activity-lines").at(-1).querySelectorAll("li").at(-1).textContent,
    "T9100pushed abc123 to work/build");
  // As it was, it isn't drawn again.
  sandbox.drawActivityDialog();
  assert.equal(rounds()[1], first2);

  // Closed, the focus goes back to its button, found again on the card drawn since.
  running.remove();
  const redrawn = sandbox.taskNode(step({ status: "done", finished_ms: 9 }));
  document.body.append(redrawn);
  await fire($("#activity-close"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, redrawn.querySelector("button[data-activity]"));
  // Opened again, only the newest attempt is open.
  await fire(redrawn.querySelector("button[data-activity]"), "click");
  assert.deepEqual(rounds().map((r) => r.open), [true, false]);
  await fire($("#activity-close"), "click");

  // A summary in the state (#3505) keeps only its latest events: its card shows them, and
  // Activity… reads its task for the whole log, then again as those events change.
  const reads = [];
  let detail = step({ status: "running", prompt: "Build it" });
  sandbox.api = async (url) => {
    reads.push(url);
    return detail;
  };
  const settled = () => new Promise((resolve) => setImmediate(resolve));
  const summed = (activity) => step({ status: "running", title: "Build it", card: { activity } });
  sandbox.state.tasks = [summed({ latest, rounds: [] })];
  redrawn.remove();
  const card = sandbox.taskNode(sandbox.state.tasks[0]);
  document.body.append(card);
  assert.deepEqual(texts(card.querySelectorAll(".step-log-latest li")), texts(shown.querySelectorAll("li")));
  assert.equal(card.querySelector(".task-details .step-log"), null);
  await fire(card.querySelector("button[data-activity]"), "click");
  assert.equal(body.textContent, "Loading its activity log…");
  await settled();
  assert.deepEqual(reads, ["/api/tasks/7"]);
  assert.deepEqual(rounds().map((r) => r.querySelector(".activity-round-title").textContent),
    ["Attempt 2 · on w1 · started T2000", "Attempt 1 · on w1 · started T100"]);
  // Drawn again with the same latest events, it doesn't read the task again.
  sandbox.drawActivityDialog();
  assert.equal(reads.length, 1);
  const pushed = line(9100, "pushed abc123 to work/build", { kind: "push" });
  detail = step({ status: "running", prompt: "Build it", card: { activity: { latest, rounds: [older, grown] } } });
  sandbox.state.tasks = [summed({ latest: [...latest.slice(1), pushed], rounds: [] })];
  sandbox.drawActivityDialog();
  await settled();
  assert.equal(reads.length, 2);
  assert.equal(rounds()[0].querySelectorAll(".activity-lines").at(-1).querySelectorAll("li").at(-1).textContent,
    "T9100pushed abc123 to work/build");
  await fire($("#activity-close"), "click");
}

dialogCases().then(() => {
  console.log("ok: a step's card shows its latest events, and Activity… shows its whole log by round and attempt");
}, (err) => {
  console.error(err);
  process.exit(1);
});
