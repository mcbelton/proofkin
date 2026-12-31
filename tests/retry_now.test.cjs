// Try again now (#2962): a failed step whose run goes on, which its timeout cancelled after it
// made progress (its `retry.now`), offers Try again now next to Try again when the run stops.
// It says it runs the step with twice its time, and POSTs /api/runs/ID/steps/STEP/retry-now;
// the agent's refusal shows on the card, in its words. A step that failed its check doesn't
// offer it. The page waits as long as the boss may take (#4431); when the run hasn't taken the
// ask yet (202), or the page stopped waiting or lost the connection, the card says so, without
// the button, until the step's state changes. app.js's taskNode runs on the small fake page of tests/fake-page.cjs,
// with the agent's answers played by a fake fetch and the time by a fake clock. tests/ui.rs
// runs this with node.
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
// Timers that run only as the test moves the time on.
const settle = () => new Promise((resolve) => setImmediate(resolve));
let now = 0;
let nextTimer = 1;
const timers = new Map();
const clock = {
  setTimeout: (fn, ms) => {
    timers.set(nextTimer, { fn, at: now + ms });
    return nextTimer++;
  },
  clearTimeout: (id) => timers.delete(id),
};
async function advance(ms) {
  await settle();
  now += ms;
  for (const [id, timer] of [...timers].sort(([, a], [, b]) => a.at - b.at)) {
    if (timer.at > now || !timers.delete(id)) continue;
    timer.fn();
  }
  await settle();
}
const sandbox = Object.assign(loadApp({ ...clock }, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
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
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(), pauseRequests: new Map(),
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

// ---------- a boss that answers late (#4431) ----------
const PATH = "/api/runs/r5/steps/close/retry-now";
const MINUTES = 60 * 1000;
const ASKED = "Asked: the run takes it at its next look";
const MAY_STILL = "The boss may still try step close again: its card changes when it does";
const said = (id = 2) => card(id).querySelector(".step-retry-asked");

/** Plays the boss from here on: Try again now waits for `reply(status, body)`, and fails once
 * the page cancels it, as fetch does, or on `drop()`, as when the connection drops; `cut(status)`
 * drops it after the answer's headers, before its body, and `stall(status)` leaves that body
 * never coming. A read of step close answers `reads.step`, or fails too when that is null. */
function slowBoss() {
  const boss = { reads: { step: null }, signal: null, reply: null, cut: null, stall: null, drop: null };
  requests.length = 0;
  sandbox.stepRetryErrors.clear();
  sandbox.fetch = (p, options = {}) => {
    const method = options.method ?? "GET";
    requests.push({ method, path: p });
    const answered = (status, body) => ({ ok: status < 400, status, statusText: "", json: async () => body });
    if (method === "GET") {
      assert.equal(p, "/api/tasks/2");
      if (!boss.reads.step) return Promise.reject(new TypeError("Failed to fetch"));
      return Promise.resolve(answered(200, structuredClone(boss.reads.step)));
    }
    return new Promise((resolve, reject) => {
      boss.signal = options.signal;
      boss.reply = (status, body) => resolve(answered(status, body));
      boss.cut = (status) => resolve({ ...answered(status), json: () => Promise.reject(new TypeError("network error")) });
      boss.stall = (status) => resolve({ ...answered(status), json: () => new Promise(() => {}) });
      boss.drop = () => reject(new TypeError("Failed to fetch"));
      options.signal.addEventListener("abort", () => reject(new DOMException("The operation was aborted.", "AbortError")));
    });
  };
  return boss;
}

/** The boss's live update of step close, drawn with the page's next frame. */
async function liveUpdate(more = {}) {
  sandbox.applyEvent({ type: "task", task: { ...structuredClone(sandbox.state.tasks[1]), ...more } });
  await advance(20);
}
const again = { status: "running", started_ms: 10, finished_ms: null, output: null, retry: null };
const failedAgain = { status: "failed", started_ms: 10, finished_ms: 20, output: timedOut };

function shownRunning() {
  assert.ok(card().matches(".running"), "the card shows the step running again");
  assert.match(card().textContent, /Running/);
  assert.equal(card().querySelector(".step-retry-going"), null);
  assert.equal(said(), null);
  assert.equal(card().querySelector(".form-error"), null);
}

/** The run takes the ask: the boss clears the step's `retry` before its state changes. The card
 * still says `text`, not that it can be tried again once the run stops. */
async function retryGone(text) {
  await liveUpdate({ retry: null });
  assert.equal(said()?.textContent, text);
  assert.equal(said().getAttribute("role"), "status");
  assert.doesNotMatch(card().textContent, /once it stops/);
  assert.equal(nowButton(), null);
}

async function answeredLateCase() {
  const boss = slowBoss();
  plan(retry("offer", { now: true }));
  const asking = fire(nowButton(), "click");
  await advance(20 * 1000);
  assert.equal(boss.signal.aborted, false, "the page still waits after 20 s");
  assert.equal(nowButton().textContent, "Trying again…");
  assert.equal(error(), "");
  boss.reply(200, { message: "Trying step close again now, from its kept work, with timeout=150m." });
  await asking;
  assert.equal(error(), "");
  assert.equal(said(), null);
  assert.equal(nowButton(), null);
  await liveUpdate(again);
  shownRunning();
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", PATH]]);
}

async function abandonedCase() {
  const boss = slowBoss();
  plan(retry("offer", { now: true }));
  boss.reads.step = { ...structuredClone(sandbox.state.tasks[1]), prompt: "Close the issue" };
  nowButton().focus();
  const asking = fire(nowButton(), "click");
  await advance(10 * MINUTES - 1);
  assert.equal(boss.signal.aborted, false, "the page waits as long as for other slow requests");
  await advance(1);
  await asking;
  assert.equal(boss.signal.aborted, true);
  const kept = () => {
    assert.equal(said().textContent, MAY_STILL);
    assert.equal(said().getAttribute("role"), "status");
    assert.equal(error(), "", "not an error");
    assert.equal(nowButton(), null, "no Try again now while the boss may still do it");
  };
  kept();
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", PATH], ["GET", "/api/tasks/2"]],
    "the page reads the step again");
  assert.equal(sandbox.state.tasks[1].prompt, "Close the issue", "and shows what it read");

  // The same state again, as when another step of the run ends: the line stays.
  await liveUpdate();
  kept();
  await liveUpdate({ retry: retry("offer", { now: true, waits_for: [] }) });
  kept();
  await liveUpdate({ retry: retry("automatic", { now: true, automatic_n: 1, automatic_of: 2 }) });
  kept();
  await retryGone(MAY_STILL);

  await liveUpdate(again);
  shownRunning();
  // Put back as it was, as when it couldn't start: a new state too, offered again.
  await liveUpdate({ status: "failed", started_ms: 1, finished_ms: 3, output: timedOut, retry: retry("offer", { now: true }) });
  assert.equal(said(), null);
  assert.equal(nowButton().textContent, "Try again now, with twice the time");
  // It times out again: offered again, as its new state says; not where that doesn't offer it.
  await liveUpdate({ ...failedAgain, retry: retry("offer", { now: true }) });
  assert.equal(said(), null);
  assert.equal(nowButton().textContent, "Try again now, with twice the time");
  await liveUpdate({ ...failedAgain, retry: retry("offer") });
  assert.equal(said(), null);
  assert.equal(nowButton(), null);
}

async function abandonedThenReadCases() {
  // The step read again runs already: the line goes at once, with no live update.
  let boss = slowBoss();
  plan(retry("offer", { now: true }));
  boss.reads.step = { ...structuredClone(sandbox.state.tasks[1]), ...again };
  let asking = fire(nowButton(), "click");
  await advance(10 * MINUTES);
  await asking;
  shownRunning();

  // It ran and timed out again while the page waited: that is a new state, offered again.
  boss = slowBoss();
  plan(retry("offer", { now: true }));
  asking = fire(nowButton(), "click");
  await liveUpdate({ ...failedAgain, retry: retry("offer", { now: true }) });
  boss.reads.step = structuredClone(sandbox.state.tasks[1]);
  await advance(10 * MINUTES);
  await asking;
  assert.equal(said(), null);
  assert.equal(nowButton().textContent, "Try again now, with twice the time");
}

async function droppedCases() {
  // The connection drops before the answer: the boss may have got the request. The page reads
  // the step again, which fails too while the boss can't be reached.
  for (const reachable of [true, false]) {
    const boss = slowBoss();
    plan(retry("offer", { now: true }));
    if (reachable) boss.reads.step = structuredClone(sandbox.state.tasks[1]);
    const asking = fire(nowButton(), "click");
    await advance(1000);
    boss.drop();
    await asking;
    assert.equal(said()?.textContent, MAY_STILL);
    assert.equal(error(), "", "not an error");
    assert.equal(nowButton(), null, "no Try again now while the boss may still do it");
    assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", PATH], ["GET", "/api/tasks/2"]]);
    await liveUpdate(again);
    shownRunning();
  }
}

async function askedCase() {
  const boss = slowBoss();
  plan(retry("offer", { now: true }));
  const toasted = toasts.length;
  const asking = fire(nowButton(), "click");
  await advance(5000);
  // The owner moved on to another control meanwhile: the focus stays there.
  const elsewhere = document.createElement("button");
  document.body.append(elsewhere);
  elsewhere.focus();
  boss.reply(202, { asked: true, message: ASKED });
  await asking;
  assert.equal(document.activeElement, elsewhere);
  elsewhere.remove();
  const kept = () => {
    assert.equal(said().textContent, ASKED);
    assert.equal(said().getAttribute("role"), "status");
    assert.equal(error(), "");
    assert.equal(nowButton(), null);
  };
  kept();
  assert.equal(toasts.length, toasted, "said once, on the card");
  await liveUpdate();
  kept();
  await retryGone(ASKED);
  await liveUpdate(again);
  shownRunning();
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", PATH]]);
}

async function askedStalledCase() {
  // The 202's body never comes: its status says enough, and the card doesn't stay busy.
  const boss = slowBoss();
  plan(retry("offer", { now: true }));
  const asking = fire(nowButton(), "click");
  await advance(3000);
  boss.stall(202);
  await advance(5000);
  assert.equal(said()?.textContent, ASKED);
  assert.equal(error(), "");
  assert.equal(nowButton(), null);
  await asking;
  await liveUpdate(again);
  shownRunning();
  assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", PATH]]);
}

async function askedCutShortCase() {
  // The connection drops after the 202's headers, before its body: it was asked all the same.
  const boss = slowBoss();
  plan(retry("offer", { now: true }));
  const toasted = toasts.length;
  const asking = fire(nowButton(), "click");
  await advance(3000);
  boss.cut(202);
  await asking;
  assert.equal(toasts.length, toasted, "not said to be tried again");
  await liveUpdate({ retry: retry("offer", { now: true }) });
  assert.equal(said()?.textContent, ASKED);
  assert.equal(error(), "");
  assert.equal(nowButton(), null);
  await liveUpdate(again);
  shownRunning();
}

async function refusedLateCase() {
  // A refusal shows as ever, however late, with the button and no other line.
  for (const status of [400, 404, 409]) {
    const boss = slowBoss();
    plan(retry("offer", { now: true }));
    const asking = fire(nowButton(), "click");
    await advance(20 * 1000);
    boss.reply(status, { error: `refused with ${status}` });
    await asking;
    assert.equal(error(), `refused with ${status}`);
    assert.equal(said(), null);
    assert.equal(nowButton().textContent, "Try again now, with twice the time");
    assert.deepEqual(requests.map((r) => [r.method, r.path]), [["POST", PATH]]);
  }
}

async function lateBossCases() {
  // The other cards as before, and step close's whatever its state.
  sandbox.renderTasks = () => list.replaceChildren(...sandbox.state.tasks
    .filter((t) => t.id === 2 || t.status === "failed").map((t) => sandbox.taskNode(t, true)));
  sandbox.renderLive = () => {};
  await answeredLateCase();
  await abandonedCase();
  await abandonedThenReadCases();
  await droppedCases();
  await askedCase();
  await askedCutShortCase();
  await askedStalledCase();
  await refusedLateCase();
}

offeredCases().then(notOfferedCases).then(refusedCases).then(lastActionAndNewerWordCases).then(lateBossCases).then(() => {
  console.log("ok: Try again now shows for a step its timeout cancelled after progress, asks the agent, shows its refusal, and says when the boss may still do it");
}, (err) => {
  console.error(err);
  process.exit(1);
});
