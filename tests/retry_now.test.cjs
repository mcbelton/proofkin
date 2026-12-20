// Try again now (#2962): a failed step whose run goes on, which its timeout cancelled after it
// made progress (its `retry.now`), offers Try again now next to Try again when the run stops.
// It says it runs the step with twice its time, and POSTs /api/runs/ID/steps/STEP/retry-now;
// the agent's refusal shows on the card, in its words. A step that failed its check doesn't
// offer it. app.js's taskNode runs on the small fake page of tests/fake-page.cjs, with the
// agent's answers played by a fake fetch. tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, fire } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");

// ---------- the page ----------
const requests = [];
const toasts = [];
let answer = () => assert.fail("no request was expected");
const list = document.createElement("ol");
list.setAttribute("id", "task-list");
const sandbox = Object.assign(loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
  document, Node, HTMLElement: Element, CSS: { escape: (s) => s },
  signIn: Promise.resolve(), authLost: false, token: "token",
  SESSION_ENDED: "The session ended", UNREACHABLE: "The agent can't be reached",
  showAuthError: () => assert.fail("the agent refused the page's token"),
  fetch: async (p, options = {}) => {
    requests.push({ method: options.method ?? "GET", path: p, body: options.body });
    const { status = 200, body } = answer();
    return { ok: status < 400, status, statusText: "", json: async () => body };
  },
  toast: (text) => toasts.push(text),
  state: { tasks: [], runs: [], peers: [] },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1 h 15 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {}, openRun: () => {},
  // The failed steps' cards of the plan, its run going on, as Tasks draws them.
  renderTasks: () => list.replaceChildren(...sandbox.state.tasks
    .filter((t) => t.status === "failed").map((t) => sandbox.taskNode(t, true))),
});
for (const file of ["markdown.js", "resume.js", "plan-family.js", "task-groups.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
document.body.append(list);

// Plan 5 (#2813): close ran into its timeout after it made edits, while add still runs;
// cleanup was skipped behind close. lint failed its check. The run is r5.
const step = (id, name, status, more = {}) => ({
  id, plan: 5, step: name, status, provider: "copilot", target: "belton-devbox", started_ms: 1, ...more,
});
const timedOut = "cancelled: it took longer than its timeout=75m: it ran 75 min and had waited 0 s";
const retry = (kind, more = {}) => ({
  kind, run: "r5", waits_for: ["add"], mode: "again", time_factor: 2, timeout_secs: 4500, ...more,
});
function plan(closeRetry, extra = []) {
  sandbox.state.tasks = [
    step(1, "build", "done", { finished_ms: 2 }),
    step(2, "close", "failed", { after: ["build"], finished_ms: 3, output: timedOut, retry: closeRetry }),
    step(3, "add", "running"),
    step(4, "cleanup", "skipped", { after: ["close"], finished_ms: 3 }),
    ...extra,
  ];
  sandbox.renderTasks();
}
const card = (id = 2) => document.getElementById(`task-${id}`);
const buttons = (id = 2) => card(id).querySelectorAll(".step-retry-going button");
const nowButton = (id = 2) => buttons(id)
  .find((b) => b.textContent.startsWith("Try again now") || b.textContent === "Trying again…") ?? null;
const error = (id = 2) => card(id).querySelector(".step-retry-going .form-error").textContent;

async function offeredCases() {
  plan(retry("offer", { now: true }));
  // Next to Try again when the run stops, saying it runs the step with twice its time.
  assert.deepEqual(buttons().map((b) => b.textContent),
    ["Try again when the run stops", "Try again now, with twice the time"]);
  const now = nowButton();
  assert.equal(now.getAttribute("type"), "button");
  assert.equal(now.getAttribute("aria-label"), "Try again now, with twice the time, step close");
  assert.match(now.getAttribute("title"), /from the work it kept, with twice the time: the steps skipped behind it wait again/);

  // It asks the agent to try close again now; busy meanwhile, it keeps the focus.
  let send;
  answer = () => ({ status: 200, body: { run: "r5", step: "close", timeout_secs: 4500, next_timeout_secs: 9000,
    message: "Trying step close again now, from its kept work, with timeout=150m." } });
  const fetchBefore = sandbox.fetch;
  sandbox.fetch = (p, options = {}) => new Promise((resolve) => {
    send = () => resolve(fetchBefore(p, options));
  });
  now.focus();
  const asking = fire(now, "click");
  const busy = nowButton();
  assert.equal(busy.textContent, "Trying again…");
  assert.equal(busy.getAttribute("aria-disabled"), "true");
  assert.equal(document.activeElement, busy);
  await fire(busy, "click");
  await new Promise((resolve) => setImmediate(resolve));
  send();
  await asking;
  sandbox.fetch = fetchBefore;
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", "/api/runs/r5/steps/close/retry-now"]],
    "one request, a second click while it runs asks nothing");
  assert.equal(toasts.at(-1), "Trying step close again now, from its kept work, with timeout=150m.");
  // Until the agent's next word on it, it isn't offered again; the focus goes to the card's
  // other action.
  assert.equal(nowButton(), null);
  assert.equal(document.activeElement, buttons()[0]);
  assert.equal(error(), "");

  // While an automatic resume follows, or one is queued, it can still run now.
  plan(retry("automatic", { now: true, automatic_n: 1, automatic_of: 2 }));
  assert.deepEqual(buttons().map((b) => b.textContent), ["Try again now, with twice the time"]);
  plan(retry("queued", { now: true }));
  assert.deepEqual(buttons().map((b) => b.textContent), ["Cancel retry", "Try again now, with twice the time"]);
  // Twice its time capped at 7 days, as the agent caps it, is said as the timeout.
  plan(retry("offer", { now: true, timeout_secs: 5 * 86400 }));
  assert.equal(nowButton().textContent, "Try again now, with timeout=7d");
}

async function notOfferedCases() {
  // A step that failed its check: Try again when the run stops only.
  const lint = step(5, "lint", "failed", { finished_ms: 3, output: "checks failed: cargo clippy",
    retry: retry("offer", { time_factor: 1, timeout_secs: undefined }) });
  plan(retry("offer", { now: true }), [lint]);
  assert.deepEqual(buttons(5).map((b) => b.textContent), ["Try again when the run stops"]);
  assert.ok(nowButton(2), "close, which timed out, still offers it");
  // Nor without the agent's word, as from an older agent, nor with no run to name.
  plan(retry("offer"));
  assert.equal(nowButton(), null);
  plan(retry("automatic", { automatic_n: 1, automatic_of: 2 }));
  assert.deepEqual(buttons(), []);
}

async function refusedCases() {
  // The agent refuses: its reason shows on the card, and the button stays.
  const said = "step close can't be tried again now: its run already ended: resume the run instead";
  plan(retry("offer", { now: true }));
  requests.length = 0;
  answer = () => ({ status: 409, body: { error: said, reason: "run_ended" } });
  await fire(nowButton(), "click");
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", "/api/runs/r5/steps/close/retry-now"]]);
  assert.equal(error(), said);
  assert.equal(nowButton().textContent, "Try again now, with twice the time");
  assert.equal(sandbox.state.tasks[1].retry.now, true);

  // Asked again and refused for another reason: that one shows.
  const other = "step close can't be tried again now: it didn't time out: only a step its timeout cancelled can be tried again now";
  answer = () => ({ status: 400, body: { error: other, reason: "not_timed_out" } });
  await fire(nowButton(), "click");
  assert.equal(error(), other);

  // On an automatic resume's card too, whose line has no other action.
  plan(retry("automatic", { now: true, automatic_n: 1, automatic_of: 2 }));
  sandbox.stepRetryErrors.clear();
  answer = () => ({ status: 409, body: { error: said, reason: "run_ended" } });
  await fire(nowButton(), "click");
  assert.equal(error(), said);
}

async function lastActionAndNewerWordCases() {
  // On an automatic resume's card, Try again now is its only action: once it is gone, the
  // focus goes to the card itself.
  plan(retry("automatic", { now: true, automatic_n: 1, automatic_of: 2 }));
  sandbox.stepRetryErrors.clear();
  answer = () => ({ status: 200, body: { message: "Trying step close again now, from its kept work, with timeout=150m." } });
  nowButton().focus();
  await fire(nowButton(), "click");
  assert.equal(nowButton(), null);
  assert.equal(document.activeElement, card());

  // The agent's newer word on the step while it asks, offering it again, is kept as it is.
  plan(retry("offer", { now: true }));
  let send;
  const fetchBefore = sandbox.fetch;
  sandbox.fetch = (p, options = {}) => new Promise((resolve) => {
    send = () => resolve(fetchBefore(p, options));
  });
  const asking = fire(nowButton(), "click");
  await new Promise((resolve) => setImmediate(resolve));
  sandbox.state.tasks[1] = { ...sandbox.state.tasks[1], retry: retry("offer", { now: true }) };
  send();
  await asking;
  sandbox.fetch = fetchBefore;
  assert.equal(sandbox.state.tasks[1].retry.now, true);
  assert.equal(nowButton().textContent, "Try again now, with twice the time");
}

offeredCases().then(notOfferedCases).then(refusedCases).then(lastActionAndNewerWordCases).then(() => {
  console.log("ok: Try again now shows for a step its timeout cancelled after progress, asks the agent, and shows its refusal");
}, (err) => {
  console.error(err);
  process.exit(1);
});
