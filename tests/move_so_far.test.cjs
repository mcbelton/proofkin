// The Move dialog for a running plan step (#1600) asks the boss how far the step got (GET on its
// move route) and says so: the attempt its model is on or a pull request step's round, the
// model's tool calls and edits, and the check it runs; what moving it now drops (a review or
// CI-fix round's uncommitted changes go with it, a conflict round's don't); and what waiting
// does. Move when this attempt (or round) ends is its primary button, beside Move now, and each
// sends its "when". tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { loadApp, statement } = require("./app-loader.cjs");

// The page's buttons are described by what the dialog says each does, which it reads out as
// it changes.
const html = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
assert.match(html, /<dl class="move-so-far" id="move-so-far" aria-live="polite" hidden><\/dl>/);
assert.match(html, /<button type="button" class="btn" id="move-now" aria-describedby="move-now-does" hidden data-icon="next">Move now<\/button>/);
assert.match(html, /<button type="submit" class="btn primary" id="move-submit" aria-describedby="move-submit-does" data-icon="next">/);

class Node {
  constructor(tag, text = "") {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.listeners = {};
    this.value = "";
    this.open = false;
  }
  set textContent(text) { this.text = text; }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  append(...children) { this.children.push(...children); }
  replaceChildren(...children) {
    this.children = children;
    this.value = children[0]?.attrs.value ?? "";
  }
  setAttribute(name, value) { this.attrs[name] = value; }
  removeAttribute(name) { delete this.attrs[name]; }
  addEventListener(name, f) { this.listeners[name] = f; }
  focus() {}
  showModal() { this.open = true; }
  close() { this.open = false; }
}

/** The dialog's elements, by selector. */
const parts = new Map();
const part = (selector) => {
  if (!parts.has(selector)) parts.set(selector, new Node("part"));
  return parts.get(selector);
};

/** The dialog's requests, each with its method and body, answered when the test says. */
const calls = [];
const page = loadApp({
  Node,
  state: {
    tasks: [], squads: [{ name: "devboxes" }],
    peers: [
      { id: "w1", name: "worker", capabilities: ["copilot"], shares: [{ name: "app" }] },
      { id: "w2", name: "worker2", capabilities: ["copilot"], shares: [{ name: "app" }] },
    ],
  },
  document: {
    createElement: (tag) => new Node(tag),
    createTextNode: (text) => new Node(null, text),
    querySelector: (selector) => part(selector),
  },
  CSS: { escape: (text) => text },
  ICONS: {},
}, statement("const MOVE_WAITING_PHASES ="), statement("const moveDialog ="));
const toasts = [];
Object.assign(page, {
  toast: (text) => toasts.push(text),
  api: (url, options = {}) => new Promise((resolve, reject) => {
    const body = options.body ? JSON.parse(options.body) : undefined;
    calls.push({ url, method: options.method ?? "GET", body, resolve, reject });
  }),
});
page.initMoveDialog();

const event = { preventDefault() {} };
const settled = () => new Promise((resolve) => setImmediate(resolve));
/** Answers the dialog's last request with `answer`. */
const reply = async (answer) => {
  calls.at(-1).resolve(answer);
  await settled();
};
/** What the dialog says of its step: [term, words, the id a button names] each. */
const facts = () => {
  const box = part("#move-so-far");
  if (box.hidden) return [];
  const pairs = [];
  for (let i = 0; i < box.children.length; i += 2) {
    const [term, words] = box.children.slice(i, i + 2);
    assert.deepEqual([term.tag, words.tag], ["dt", "dd"]);
    pairs.push([term.textContent, words.textContent, words.attrs.id]);
  }
  return pairs;
};
/** The dialog's buttons: Move now (when shown) and its primary one, with whether each is
 * aria-disabled. Neither is ever disabled, so it keeps the focus (#2670). */
const held = (button) => {
  assert.ok(!button.disabled, `${button.textContent} is never disabled`);
  return button.attrs["aria-disabled"] === "true";
};
const buttons = () => [
  ...(part("#move-now").hidden ? [] : [[part("#move-now").textContent, held(part("#move-now"))]]),
  [part("#move-submit").textContent, held(part("#move-submit"))],
];

const url = "https://github.com/acme/app/pull/7";
const step = (progress) => ({
  id: 5, step: "build", plan: 3, provider: "copilot", target: "worker:app", started_ms: 1,
  status: "running", progress,
});
const ship = (progress) => ({
  id: 7, step: "ship", plan: 3, provider: "copilot", target: "worker:app", started_ms: 1,
  pull_request: true, status: "running", pull: { number: 7, url }, progress: { pull: { number: 7, url }, ...progress },
});
const soFar = (more) => ({
  running: true, peer: "worker", round: null, attempt: null, attempts: null, tool_calls: null, edits: null,
  files: null, check: null, progress: null, when: ["now", "attempt_end"], moving_to: null, ...more,
});

(async () => {
  // A step whose second attempt runs its check: the dialog asks the boss how far it got, says it
  // does, and moves nothing until it knows.
  const checking = step({ phase: "checking", text: "attempt 2 of 3: running check test (1 of 2)", attempt: 2, attempts: 3 });
  page.openMoveDialog(checking, null);
  assert.equal(part("#move-dialog").open, true);
  assert.deepEqual(calls.map((call) => [call.url, call.method]), [["/api/plans/3/steps/build/move", "GET"]],
    "it asks the boss how far the step got");
  assert.deepEqual(facts(), [["How far it got", "Loading…", undefined]]);
  assert.deepEqual(buttons(), [["Move now", true], ["Move when this attempt ends", true]]);
  await page.submitMove(event);
  assert.equal(calls.length, 1, "nothing moves while it asks");

  // It says how far: the attempt, the model's tool calls and edits, and the check it runs; what
  // moving it now drops; and what waiting for the attempt does.
  await reply(soFar({
    attempt: 2, attempts: 3, tool_calls: 14, edits: 3, files: 2, check: "test",
    progress: "attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running check test",
  }));
  assert.deepEqual(facts(), [
    ["How far it got", "attempt 2 of 3: 14 tool calls, 3 edits to 2 files; running check test", undefined],
    ["Move now", "worker stops it and its check test now, dropping what attempt 2 of 3 hasn't committed: "
      + "3 edits to 2 files. It starts over where you move it.", "move-now-does"],
    ["Move when this attempt ends", "worker finishes attempt 2 of 3 first, and the step moves as its next "
      + "attempt begins. It doesn't move if that attempt ends the step.", "move-submit-does"],
  ]);
  assert.deepEqual(buttons(), [["Move now", false], ["Move when this attempt ends", false]]);

  // The primary button moves it once its attempt ends, saying so while it asks.
  part("#move-why").value = " worker is overloaded ";
  const waits = page.submitMove(event);
  assert.deepEqual([calls.at(-1).url, calls.at(-1).method, calls.at(-1).body],
    ["/api/plans/3/steps/build/move", "POST", { to: "@worker2", why: "worker is overloaded", when: "attempt_end" }]);
  assert.deepEqual(buttons(), [["Move now", true], ["Moving…", true]]);
  calls.at(-1).resolve({ message: "Moving step build of plan 3 from worker to @worker2 once attempt 2 of 3 ends" });
  await waits;
  assert.equal(part("#move-dialog").open, false);
  assert.equal(toasts.at(-1), "Moving step build of plan 3 from worker to @worker2 once attempt 2 of 3 ends");

  // A step moving once its attempt ends says so; Move now (no "when") says it while it asks, and a
  // refusal shows in the server's words, keeping what was typed.
  page.openMoveDialog(step({ phase: "running", text: "attempt 1 of 2: the model is working", attempt: 1, attempts: 2 }), null);
  await reply(soFar({
    attempt: 1, attempts: 2, tool_calls: 5, edits: 0, files: 0, progress: "attempt 1 of 2: 5 tool calls, no edits",
    moving_to: "@worker2",
  }));
  assert.deepEqual(facts().slice(1, 3).map(([term, words]) => [term, words]), [
    ["Moving already", "It moves to @worker2 when this attempt ends, as asked. A new move takes its place."],
    ["Move now", "worker stops it now, dropping attempt 1 of 2, which has made no edits yet. It starts over where you move it."],
  ]);
  part("#move-why").value = "now";
  part("#move-now").listeners.click(event);
  assert.deepEqual(calls.at(-1).body, { to: "@worker2", why: "now" });
  assert.deepEqual(buttons(), [["Moving…", true], ["Move when this attempt ends", true]]);
  calls.at(-1).reject(new Error("step build has already ended"));
  await settled();
  assert.equal(part("#move-dialog").open, true);
  assert.equal(part("#move-error").textContent, "step build has already ended");
  assert.equal(part("#move-why").value, "now");
  assert.deepEqual(buttons(), [["Move now", false], ["Move when this attempt ends", false]]);

  // A step on its last attempt (most steps make one) only moves now, as that attempt ends the
  // step; while the dialog asks, its card says how many attempts it makes.
  page.openMoveDialog({ ...step({ phase: "running", text: "the model is working" }), card: { attempts: 2 } }, null);
  assert.deepEqual(buttons(), [["Move now", true], ["Move when this attempt ends", true]]);
  page.openMoveDialog(step({ phase: "running", text: "attempt 1 of 1: the model is working", attempt: 1, attempts: 1 }), null);
  assert.deepEqual(buttons(), [["Move now", true]]);
  await reply(soFar({
    attempt: 1, attempts: 1, tool_calls: 2, edits: 1, files: 1, progress: "attempt 1 of 1: 2 tool calls, 1 edit to 1 file",
    when: ["now"],
  }));
  assert.deepEqual(facts(), [
    ["How far it got", "attempt 1 of 1: 2 tool calls, 1 edit to 1 file", undefined],
    ["Move now", "worker stops it now, dropping what attempt 1 of 1 hasn't committed: 1 edit to 1 file. It starts over "
      + "where you move it. It can only move now: this attempt, its last, ends the step.", "move-submit-does"],
  ]);
  assert.deepEqual(buttons(), [["Move now", false]]);
  const last = page.submitMove(event);
  assert.deepEqual(calls.at(-1).body, { to: "@worker2" });
  calls.at(-1).resolve({});
  await last;

  // A pull request step's review round: its uncommitted changes go with it, and it waits for the
  // round rather than the attempt.
  page.openMoveDialog(ship({ phase: "running", text: "review round 1 of 3 · attempt 1 of 2: the model is addressing pull request review comments" }), null);
  assert.equal(part("#move-intro").textContent,
    "Send this step, which follows pull request #7 on worker, to another peer or squad, which takes the pull request "
    + "over. A review or CI-fix round in progress goes on there from what it changed and hasn't committed; a conflict "
    + "round's changes are dropped.");
  assert.deepEqual(buttons(), [["Move now", true], ["Move when this round ends", true]]);
  await reply(soFar({
    round: "review round 1 of 3", attempt: 1, attempts: 2, tool_calls: 5, edits: 1, files: 1,
    progress: "review round 1 of 3, attempt 1 of 2: 5 tool calls, 1 edit to 1 file",
  }));
  assert.deepEqual(facts(), [
    ["How far it got", "review round 1 of 3, attempt 1 of 2: 5 tool calls, 1 edit to 1 file", undefined],
    ["Move now", "worker stops review round 1 of 3 now. What it changed and hasn't committed goes with the step: "
      + "where you move it, the round goes on from those changes and runs its checks again.", "move-now-does"],
    ["Move when this round ends", "worker finishes review round 1 of 3 first, and the step moves before its next "
      + "round, with nothing dropped.", "move-submit-does"],
  ]);
  const later = page.submitMove(event);
  assert.deepEqual(calls.at(-1).body, { to: "@worker2", when: "attempt_end" });
  calls.at(-1).resolve({});
  await later;

  // A CI fix running its check goes with it too; a conflict round's changes don't.
  page.openMoveDialog(ship({ phase: "checking", text: "CI fix 2 of 2 · attempt 1 of 2: running check test" }), null);
  await reply(soFar({ round: "CI fix 2 of 2", attempt: 1, attempts: 2, check: "test", progress: "CI fix 2 of 2, attempt 1 of 2; running check test" }));
  assert.equal(facts()[1][1], "worker stops CI fix 2 of 2 and its check test now. What it changed and hasn't committed "
    + "goes with the step: where you move it, the round goes on from those changes and runs its checks again.");
  page.openMoveDialog(ship({ phase: "running", text: "conflict update with main at `abc1234` · attempt 1 of 2: the model is resolving conflicts" }), null);
  await reply(soFar({ round: "conflict update with main at `abc1234`", attempt: 1, attempts: 2, progress: "conflict update with main at `abc1234`, attempt 1 of 2" }));
  assert.equal(facts()[1][1], "worker stops conflict update with main at `abc1234` now, dropping what it changed and "
    + "hasn't committed. Where you move it, pull request #7 is taken over and goes on with its next round.");

  // Between rounds nothing is dropped: it moves now, its one button.
  page.openMoveDialog(ship({ phase: "pull_request", waiting: "github", text: "waiting for GitHub checks on `abc1234`" }), null);
  assert.deepEqual(buttons(), [["Move now", true]]);
  await reply(soFar({ when: ["now"] }));
  assert.deepEqual(facts(), [
    ["How far it got", "No round runs on worker now.", undefined],
    ["Move now", "No round runs, so nothing is dropped: where you move it, pull request #7 is taken over and goes "
      + "on with its next round.", "move-submit-does"],
  ]);
  assert.deepEqual(buttons(), [["Move now", false]]);
  const between = page.submitMove(event);
  assert.deepEqual(calls.at(-1).body, { to: "@worker2" });
  calls.at(-1).resolve({});
  await between;

  // When the boss can't say, the dialog says why in its words and the step can still move now.
  page.openMoveDialog(checking, null);
  calls.at(-1).reject(new Error("plan 3 is not running here"));
  await settled();
  assert.equal(part("#move-error").textContent, "plan 3 is not running here");
  assert.deepEqual(facts(), []);
  assert.deepEqual(buttons(), [["Move now", false]]);

  // An answer for a dialog opened or closed since is dropped.
  page.openMoveDialog(checking, null);
  const first = calls.at(-1);
  page.openMoveDialog(ship({ phase: "pull_request", waiting: "github", text: "waiting for GitHub checks" }), null);
  first.resolve(soFar({ attempt: 2, attempts: 3, progress: "attempt 2 of 3" }));
  await settled();
  assert.deepEqual(facts(), [["How far it got", "Loading…", undefined]]);
  part("#move-dialog").close();
  part("#move-dialog").listeners.close();
  await reply(soFar({ when: ["now"] }));
  assert.deepEqual(facts(), [["How far it got", "Loading…", undefined]], "closed: nothing changes");

  // A step the boss says no longer runs moves as one that hasn't started; one that hasn't started,
  // and a plan's steps, ask nothing and say nothing of how far.
  page.openMoveDialog(checking, null);
  await reply({ running: false, when: ["now"], moving_to: null });
  assert.match(part("#move-intro").textContent, /^Send a step that hasn't started/);
  assert.deepEqual([facts(), buttons()], [[], [["Move step", false]]]);
  const asked = calls.length;
  page.openMoveDialog(step({ phase: "queued", text: "waiting for a free slot" }), null);
  assert.deepEqual([calls.length, facts(), buttons()], [asked, [], [["Move step", false]]]);
  page.openGroupMoveDialog({ plan: 3, steps: [checking] }, null);
  assert.deepEqual([calls.length, facts(), buttons()], [asked, [], [["Move steps", false]]]);

  // Nothing to move it to: its button stays enabled (#2670); pressed, it says why under the
  // form, with the focus on the field, and sends nothing.
  const { peers, squads } = page.state;
  Object.assign(page.state, { peers: [peers[0]], squads: [] });
  page.openMoveDialog(step({ phase: "queued", text: "waiting for a free slot" }), null);
  assert.equal(part("#move-to").value, "");
  assert.deepEqual(buttons(), [["Move step", false]], "an incomplete form keeps its button");
  await page.submitMove(event);
  assert.equal(calls.length, asked);
  assert.equal(part("#move-error").textContent, "No other peer or squad is connected to move it to.");
  Object.assign(page.state, { peers, squads });
  console.log("ok: the Move dialog says how far a running step got and moves it now or when its attempt ends");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
