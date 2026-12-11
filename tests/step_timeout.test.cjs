// A step's timeout in the web UI, now that only the time its task runs counts (#1629): a
// running step's card says how much of its timeout it has used, and the Resume… dialog says how
// long a step its timeout cancelled ran and had waited, and offers it a new timeout beside the
// one it ran with, which resuming asks for as {"how":"again","timeout":…}. app.js's taskNode
// and resume.js's dialog run on the small fake page of tests/fake-page.cjs, with the agent's
// answers to POST /api/runs/ID/resume played by a fake fetch. tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// What the dialog reads of its controls, as the browser has it.
Object.defineProperties(Element.prototype, {
  type: { get() { return this.getAttribute("type") ?? ""; }, set(v) { this.setAttribute("type", v); } },
  tagName: { get() { return this.localName.toUpperCase(); } },
  childElementCount: { get() { return this.children.length; } },
});

// ---------- the page ----------
const requests = [];
let answer = () => assert.fail("no request was expected");
const sandbox = Object.assign(loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
  document, Node, HTMLElement: Element,
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    requests.push({ method: options.method ?? "GET", path: p, body: options.body });
    const { status = 200, body } = answer();
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: () => {},
  state: { tasks: [], runs: [] },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1 h 10 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
});
vm.runInContext(fs.readFileSync(path.join(ui, "resume.js"), "utf8"), sandbox, { filename: "resume.js" });
mount(index, "dialog", 'id="resume-dialog"');
document.body.append(sandbox.el("dialog", { id: "run-dialog" }), sandbox.el("h2", { id: "tasks-h", tabindex: "-1" }));
$("#resume-form").reset = () => {
  $("#resume-note").value = "";
};
sandbox.initResumeDialog();

// ---------- a step's card ----------
const card = (more) => sandbox.taskNode({
  id: 7, step: "docs", plan: 3, provider: "copilot", target: "w1:app", started_ms: 1, ...more,
});
const timeoutLine = (node) => node.querySelector(".step-timeout");
const used = { ran_secs: 960, timeout_secs: 3600, text: "ran 16 min of its 1 h" };

// Its task runs: the card says how much of its timeout it has used, in the boss's words.
const running = card({ status: "running", progress: { phase: "running", text: "the model is working", timeout: used } });
assert.equal(timeoutLine(running).textContent, "Timeout: ran 16 min of its 1 h");
assert.equal(timeoutLine(running).getAttribute("title"),
  "Only the time its task runs counts toward its timeout, not the time it waits on its peer, nor the time its checks run after its model, nor the time it merges its base branch in, up to as long as its timeout");
// Queued again, it still says what it used; queued before its task ran, the boss says nothing.
const requeued = { phase: "queued", text: "waiting for a free slot on w1 (next in line)", timeout: used };
assert.equal(timeoutLine(card({ status: "running", progress: requeued })).textContent, "Timeout: ran 16 min of its 1 h");
const queued = { phase: "queued", text: "waiting for a free slot on w1 (3 tasks ahead)" };
assert.equal(timeoutLine(card({ status: "running", progress: queued })), null);
// The time it merges its base branch in doesn't count (#1943): while it merges, it says so,
// and once it merged, the boss's words say how long that took.
const merging = {
  phase: "running", text: "resolving conflicts from the repository update", merging: true,
  timeout: { ...used, text: "ran 16 min of its 1 h, not counting 5 min merging its base branch" },
};
assert.equal(timeoutLine(card({ status: "running", progress: merging })).textContent,
  "Timeout: ran 16 min of its 1 h, not counting 5 min merging its base branch; merging its base branch now, which doesn't count");
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, merging: false } })).textContent,
  "Timeout: ran 16 min of its 1 h, not counting 5 min merging its base branch");
// Once it has merged as long as its timeout, the time it merges counts, and it says so.
const counting = { ran_secs: 3000, timeout_secs: 3600, text: "ran 50 min of its 1 h, not counting 1 h merging its base branch", merging_counts: true };
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, timeout: counting } })).textContent,
  "Timeout: ran 50 min of its 1 h, not counting 1 h merging its base branch; merging its base branch now, which counts: it has merged as long as its timeout");
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, merging: false, timeout: counting } })).textContent,
  "Timeout: ran 50 min of its 1 h, not counting 1 h merging its base branch");
assert.equal(timeoutLine(card({ status: "running", progress: { ...merging, timeout: undefined } })), null, "no timeout=: nothing to say");
// Its timeout cancelled it: its error says how long it ran and had waited.
const cancelled = "cancelled: it took longer than its timeout=1h: it ran 1 h and had waited 44 min";
assert.equal(card({ status: "failed", finished_ms: 2, output: cancelled }).querySelector("pre").textContent, cancelled);

// ---------- what the dialog says of a step its timeout cancelled ----------
const timedOut = (timeout, ran, waited) => sandbox.resumeTimedOutText({
  timeout_secs: timeout, timed_out: { ran_secs: ran, waited_secs: waited },
});
// In the words the boss's cancellation uses.
assert.equal(timedOut(5400, 5410, 245), "Its timeout=90m cancelled it: it ran 1 h 30 min and had waited 4 min 5 s.");
assert.equal(timedOut(45, 45, 0), "Its timeout=45s cancelled it: it ran 45 s and had waited 0 s.");
assert.equal(timedOut(86400, 86400, 600), "Its timeout=1d cancelled it: it ran 24 h and had waited 10 min.");
// A run of an older release didn't say how long it ran.
assert.equal(timedOut(3600, null, null), "Its timeout=1h cancelled it.");
assert.equal(sandbox.resumeTimedOutText({ timeout_secs: 3600, timed_out: null }), null, "another failure");

// ---------- the Resume… dialog ----------
// Run r1 stopped: impl was done; docs's timeout=1h cancelled it once it had run an hour, after
// 44 minutes in its peer's queue; review, with timeout=30m, failed its check; ship didn't run.
// Both failed steps can send impl's work back.
const sendBack = { send_back: ["impl"], runs_if_sent_back: ["impl", "docs", "review", "ship"] };
const docs = {
  step: "docs", peer: "w1", on: "@w1:app", movable: true, places: ["@w2:app"], ...sendBack,
  timeout_secs: 3600, timed_out: { ran_secs: 3600, waited_secs: 2640 },
};
const review = {
  step: "review", peer: "w1", on: "@w1:app", movable: true, places: ["@w2:app"], ...sendBack,
  timeout_secs: 1800, timed_out: null,
};
const preview = {
  steps: [
    { step: "impl", status: "done", after: [] },
    { step: "docs", status: "failed", after: ["impl"] },
    { step: "review", status: "failed", after: ["impl"] },
    { step: "ship", status: "skipped", after: ["docs", "review"] },
  ],
  reused: ["impl"], runs: ["docs", "review", "ship"], failed: [docs, review],
};
const opener = sandbox.el("button", { type: "button", "aria-label": "Resume evidence run r1" });
document.body.append(opener);
const open = () => sandbox.openResumeDialog("r1", opener, { resume: preview });
const fieldset = (step) => $("#resume-failed").querySelectorAll("fieldset")
  .find((f) => f.querySelector("legend").textContent === `Step ${step} failed on w1`);
const field = () => document.getElementById("resume-timeout-docs");
const type = (input, value) => {
  input.value = value;
  return fire(input, "input");
};
/** Resume run, the agent answering `status` with `body`: what the page asked. */
async function resume(status = 200, body = { plan: 4, run: "r2", steps: {} }) {
  answer = () => ({ status, body });
  const before = requests.length;
  await fire($("#resume-form"), "submit");
  assert.equal(requests.length, before + 1, "one request");
  const { method, path: url, body: sent } = requests.at(-1);
  assert.deepEqual([method, url], ["POST", "/api/runs/r1/resume"]);
  return JSON.parse(sent);
}

async function dialogCases() {
  await open();
  // It says how long the step ran and had waited, and offers a new timeout under Run it again:
  // labelled above, the timeout it ran with beside it, hinted below.
  assert.equal(fieldset("docs").querySelector(".resume-timed-out").textContent,
    "Its timeout=1h cancelled it: it ran 1 h and had waited 44 min.");
  const label = field().closest("label");
  assert.ok(fieldset("docs").querySelector(".team-sub").contains(label));
  assert.equal(label.children[0].textContent, "New timeout (optional)");
  assert.equal(field().type, "text");
  assert.equal(field().nextElementSibling.textContent, "instead of 1h");
  const hint = document.getElementById(field().getAttribute("aria-describedby"));
  assert.equal(label.children.at(-1), hint);
  assert.equal(hint.className, "muted small");
  assert.equal(hint.textContent, "Written as in the plan, such as 90m, 2h or 1d (s, m, h or d; at most 7d). "
    + "Only the time it runs counts. Leave it empty to keep 1h.");
  // Another failure, even of a step with a timeout, is offered none.
  assert.equal(document.getElementById("resume-timeout-review"), null);
  assert.doesNotMatch(fieldset("review").textContent, /timeout/i);

  // Without a new timeout, it asks as before.
  assert.deepEqual(await resume(), { steps: {} });
  assert.ok(!$("#resume-dialog").open);

  // With one, the step runs again with it; elsewhere too.
  await open();
  await type(field(), "2h");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "2h" } } });
  await open();
  const where = document.getElementById("resume-on-docs");
  where.value = "@w2:app";
  await fire(where, "change");
  await type(field(), " 90m ");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", on: "@w2:app", timeout: "90m" } } });

  // A timeout the plan's timeout= refuses: the agent's words show, and what was typed stays.
  await open();
  await type(field(), "8d");
  const refusal = 'step docs: timeout= must be more than 0 and at most 7 days, got "8d"';
  assert.deepEqual(await resume(400, { error: refusal }), { steps: { docs: { how: "again", timeout: "8d" } } });
  assert.equal($("#resume-error").textContent, refusal);
  assert.equal(field().value, "8d");
  assert.ok($("#resume-dialog").open);
  assert.equal($("#resume-submit").textContent, "Resume run");
  assert.ok(!$("#resume-submit").disabled);
  await type(field(), "7d");
  assert.deepEqual(await resume(), { steps: { docs: { how: "again", timeout: "7d" } } });

  // Its work sent back, it takes no timeout: the field is off while that is chosen.
  await open();
  await type(field(), "2h");
  const back = fieldset("docs").querySelector('input[value="send_back"]');
  back.checked = true;
  await fire(back, "change");
  assert.ok(field().disabled);
  assert.deepEqual(await resume(), { steps: { docs: { how: "send_back" } } });
}

dialogCases().then(() => {
  console.log("ok: a step's card says what it used of its timeout, and Resume… gives a step its timeout cancelled more time");
}, (err) => {
  console.error(err);
  process.exit(1);
});
