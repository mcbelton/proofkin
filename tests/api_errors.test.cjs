// The page's requests (api() in ui/app.js, and the download buttons that read the answer
// themselves): one that no answer came back to says the page can't
// reach the agent, not the browser's "Failed to fetch"; one the page cancelled stays cancelled.
// One that hasn't answered within its limit (15 s, longer for requests known to be slow) is
// cancelled and says what waited and for how long (#2020, #3496); one that fails sooner says
// its own error. Only what a button waits on has a limit: the page's own reads wait as long
// as a busy agent takes, so its state still loads,
// and a resume, which waits for peers to reconnect and checks its plan, has the slow limit, as
// has answering a request for approval (#2349).
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, statement, take } = require("./app-loader.cjs");
const { Element } = require("./fake-page.cjs");

// Timers that run only as the test moves the time on.
let now = 0;
const timers = new Map();
let nextTimer = 1;
const clock = {
  setTimeout: (fn, ms) => { timers.set(nextTimer, { fn, at: now + ms }); return nextTimer++; },
  clearTimeout: (id) => timers.delete(id),
};
const advance = async (ms) => {
  now += ms;
  for (const [id, t] of [...timers].sort(([, a], [, b]) => a.at - b.at)) {
    if (t.at > now) continue;
    timers.delete(id);
    t.fn();
  }
  await new Promise((resolve) => setImmediate(resolve));
};

let answer = () => {};
const sent = [];
const page = loadApp({
  signIn: Promise.resolve(), authLost: false, token: "token", ...clock,
  fetch: async (path, options) => {
    sent.push({ path, options });
    return answer(options);
  },
}, statement("const SESSION_ENDED"), statement("const UNREACHABLE"));
page.showAuthError = () => {};
const unreachable = vm.runInContext("UNREACHABLE", page);
const shortWait = "The request took longer than 15 seconds. Check the result before trying again.";
const longWait = "The request took longer than 10 minutes. Check the result before trying again.";

/** An answer that never comes, as for a request the browser holds back: it fails once the
 * request is cancelled, as fetch does. */
const heldBack = (options) => new Promise((_, reject) => {
  options.signal.addEventListener("abort", () => reject(new DOMException("The operation was aborted.", "AbortError")));
});
const ok = { status: 200, ok: true, json: async () => ({ saved: true }) };

/** An answer a busy agent sends only once the test calls send(body): until then the request
 * waits, and it fails if it is cancelled, as fetch does. */
function lateAnswer() {
  let reply = null;
  return {
    answer: (options) => new Promise((resolve, reject) => {
      reply = (body) => resolve({ status: 200, ok: true, json: async () => body });
      options.signal.addEventListener("abort", () => reject(new DOMException("The operation was aborted.", "AbortError")));
    }),
    send: (body) => reply(body),
  };
}

/** Sends a request to `path` the agent never answers; returns how it ended, once `ms` passed. */
async function holdBack(path, ms, method = "PUT") {
  answer = heldBack;
  let ended = null;
  page.api(path, { method, body: "{}" }).then(() => { ended = "answered"; }, (err) => { ended = err; });
  await advance(0);
  await advance(ms);
  return { get ended() { return ended; }, signal: sent.at(-1).options.signal };
}

async function unreachableOrCancelled() {
  answer = () => { throw new TypeError("Failed to fetch"); };
  await assert.rejects(page.api("/api/workiq"), (err) => {
    assert.equal(err.message, unreachable);
    assert.match(err.message, /^Can't reach this agent/);
    return true;
  });

  answer = () => { throw new DOMException("The operation was aborted.", "AbortError"); };
  await assert.rejects(page.api("/api/chat/context-preview"), { name: "AbortError" });
  return "the page says when it can't reach the agent, and cancelled requests stay cancelled";
}

async function heldBackPastItsLimit() {
  // A save held back: still waiting at 14.9 s, cancelled with the message at 15 s.
  let held = await holdBack("/api/scopes/skills/plex", 14900);
  assert.equal(held.ended, null, "the request still waits before its limit");
  assert.equal(held.signal.aborted, false);
  await advance(100);
  assert.equal(held.signal.aborted, true, "past its limit the request is cancelled, so it is never sent later");
  assert.equal(held.ended?.message, shortWait);
  assert.equal(timers.size, 0);

  // The model may still be drafting when the page stops waiting (#3496).
  held = await holdBack("/api/factory/drafts", 10 * 60 * 1000 - 1, "POST");
  assert.equal(held.ended, null, "a factory draft still waits just before its limit");
  await advance(1);
  assert.equal(held.signal.aborted, true);
  assert.match(held.ended.message, /^The draft took longer than 10 minutes\b/);
  assert.doesNotMatch(held.ended.message, /tabs|free connection/i);

  // Requests known to do slow work wait 10 minutes; checks tried once wait as long as they run.
  for (const path of ["/api/repos/app/sync", "/api/tracker/items?state=open",
    "/api/schedule-check", "/api/schedules", "/api/schedules/nightly"]) {
    held = await holdBack(path, 15000);
    assert.equal(held.ended, null, `${path} waits past 15 s`);
    await advance(10 * 60 * 1000 - 15000);
    assert.equal(held.ended?.message, longWait, `${path} waits 10 minutes`);
  }
  for (const what of ["evaluation", "improvement"]) {
    const path = `/api/factory/agents/a/${what}s`;
    held = await holdBack(path, 10 * 60 * 1000, "POST");
    assert.ok(held.signal.aborted);
    assert.equal(held.ended.message, `The ${what} request took longer than 10 minutes. Check the result before trying again.`);
  }
  held = await holdBack("/api/shares/app/checks/try", 60 * 60 * 1000);
  assert.equal(held.ended, null, "checks tried once keep no limit");
  // The agent bounds each try of a plan's draft, and Stop ends it (#4403).
  held = await holdBack("/api/plans/draft", 60 * 60 * 1000, "POST");
  assert.equal(held.ended, null, "a plan's draft keeps no limit");
  held = await holdBack("/api/plans/draft/cancel", 15000, "POST");
  assert.equal(held.ended?.message, shortWait, "Stop doesn't wait as long as the draft");
  assert.equal(timers.size, 0);

  // A request that fails sooner says its own error, and one that answers clears its limit.
  answer = () => ({ status: 409, ok: false, statusText: "Conflict", json: async () => ({ error: "the skill changed meanwhile" }) });
  await assert.rejects(page.api("/api/scopes/skills/plex", { method: "PUT" }), { message: "the skill changed meanwhile" });
  answer = () => ok;
  assert.deepEqual(await page.api("/api/scopes/skills/plex", { method: "PUT" }), { saved: true });
  assert.equal(timers.size, 0, "an answered request leaves no timer");

  // The page's own cancel still cancels, before the limit, and stays a cancel.
  answer = heldBack;
  const controller = new AbortController();
  const asked = page.api("/api/chat/context-preview", { signal: controller.signal });
  await advance(0);
  controller.abort();
  await assert.rejects(asked, { name: "AbortError" });
  assert.equal(timers.size, 0);

  // A download button, which reads the agent's answer itself, has the same limit: it comes
  // back with the message, and its request is cancelled.
  answer = heldBack;
  const toasts = [];
  page.toast = (message, kind) => toasts.push({ message, kind });
  const button = new Element("button");
  const download = page.downloadRun("run-1", button);
  await advance(0);
  assert.equal(button.getAttribute("aria-disabled"), "true", "the download button is busy while it waits");
  assert.equal(button.disabled, false, "busy, never disabled (#2670)");
  await advance(15000);
  await download;
  assert.equal(sent.at(-1).path, "/api/runs/run-1/file");
  assert.equal(sent.at(-1).options.signal.aborted, true, "the download is cancelled, so it is never sent later");
  assert.ok(!button.hasAttribute("aria-disabled") && !button.hasAttribute("data-busy"), "the download button comes back");
  assert.deepEqual(toasts, [{ message: shortWait, kind: "error" }]);
  assert.equal(timers.size, 0);
  return "a request cancelled at its limit names the wait; one that fails sooner says its own error";
}

async function slowState() {
  // A busy agent can take over 20 s to answer /api/state: the page's own reads have no limit,
  // so its state still loads, and the page never says the browser waits for a connection.
  Object.assign(page, { state: {}, stateRequest: 0, stateRead: null, heldEvents: [], snapshotSeq: undefined, delayedRefresh: null });
  page.checkUiUpdate = () => false;
  // What loadState draws and loads once it has the state isn't under test here.
  for (const [, name] of take("loadState").matchAll(/\b((?:load|render|sync)\w+)\(/g)) {
    if (name !== "loadState") page[name] = async () => {};
  }
  // Nor the panes it asks to be drawn (requestRedraw, #3184).
  page.renderPeers = () => {};
  page.renderTasks = () => {};
  page.renderApprovals = () => {};
  // Nor how fresh the live parts say they are, or their runs (#2619), or the reads put off until
  // what draws them shows (#3182).
  page.renderLive = () => {};
  page.liveRuns = async () => {};
  for (const name of ["liveAudit", "liveOps", "liveSchedules", "readSettings", "readShown"]) page[name] = async () => {};
  page.$ = () => null;
  const busy = lateAnswer();
  answer = busy.answer;
  const loading = page.loadState();
  await advance(0);
  assert.equal(sent.at(-1).path, "/api/state");
  await advance(20000);
  assert.equal(sent.at(-1).options.signal.aborted, false, "the page still waits for its state after 20 s");
  assert.equal(timers.size, 0, "the page's own reads have no limit");
  busy.send({ seq: 1, me: { name: "boss" }, peers: [], trusted: [], squads: [], feed: [], tasks: [], ignored: [], approvals: [] });
  await loading;
  assert.equal(page.state.me.name, "boss", "the state loads");

  // Its health too, past even the 10 minutes of requests known to be slow.
  const health = lateAnswer();
  answer = health.answer;
  const ops = page.api("/api/ops");
  await advance(11 * 60 * 1000);
  assert.equal(sent.at(-1).options.signal.aborted, false);
  health.send({ open_incidents: 0 });
  assert.deepEqual(await ops, { open_incidents: 0 });
  assert.equal(timers.size, 0);
  return "the page's own reads wait as long as the agent takes: a slow /api/state still loads";
}

async function slowResume() {
  // Resuming a run waits up to 10 s for peers to reconnect, then checks the plan: past 15 s its
  // button stays busy until the agent answers, and then shows the run it resumed in.
  const failed = { id: 7, plan: 1, step: "ship", status: "failed", run: "old" };
  Object.assign(page, {
    state: { runs: [{ id: "old" }], tasks: [] }, stepRetryRequests: new Set(), stepRetryErrors: new Map(),
    el: (tag, attrs, ...children) => ({ tag, attrs, children }),
    renderTasks() {}, loadRuns: async () => {}, document: {},
  });
  const choice = () => page.stepRetryChoice(failed, null, page.state.runs);
  const button = () => page.stepRetryNode(failed, choice()).children[0];
  const busy = lateAnswer();
  answer = busy.answer;
  const resuming = page.retryStep(failed, choice());
  await advance(0);
  assert.equal(sent.at(-1).path, "/api/runs/old/resume");
  for (const [ms, at] of [[15100, "15.1 s"], [44900, "1 minute"]]) {
    await advance(ms);
    assert.equal(button().children[0], "Resuming…", `the button is still busy at ${at}`);
    assert.equal(button().attrs["aria-disabled"], "true");
    assert.equal(button().attrs.disabled, undefined, "busy, never disabled (#2670)");
  }
  assert.equal(sent.at(-1).options.signal.aborted, false, "the resume is never cancelled while the agent works on it");
  busy.send({ plan: 2, steps: {}, run: "new" });
  await resuming;
  assert.equal(page.stepRetryErrors.size, 0, "the agent's answer comes back, not the browser's wait");
  assert.deepEqual(JSON.parse(JSON.stringify(choice())), { kind: "resumed", run: "new", plan: 2, outcome: null });
  assert.equal(timers.size, 0);
  return "a resume past 15 s keeps its button busy until the agent answers";
}

async function slowApproval() {
  // Answering a request for approval (#2349): a lead's approval answers at once, but rejecting
  // one, or answering a peer's, reaches it, and the agent answers in a task of its own however
  // long that takes. Either waits past 15 s for the agent's answer, up to the 10 minutes of
  // requests known to be slow.
  for (const path of ["/api/develop/approvals/r1", "/api/approvals/41"]) {
    const busy = lateAnswer();
    answer = busy.answer;
    let ended = null;
    page.api(path, { method: "POST", body: JSON.stringify({ approve: false }) })
      .then((body) => { ended = body; }, (err) => { ended = err; });
    await advance(0);
    assert.equal(sent.at(-1).path, path);
    await advance(60 * 1000);
    assert.equal(ended, null, `${path} still waits after a minute`);
    assert.equal(sent.at(-1).options.signal.aborted, false);
    busy.send({ outcome: "rejected" });
    await advance(0);
    assert.deepEqual(ended, { outcome: "rejected" }, "the agent's answer comes back");
    assert.equal(timers.size, 0, "an answered request leaves no timer");

    const held = await holdBack(path, 10 * 60 * 1000 - 100);
    assert.equal(held.ended, null, `${path} waits up to 10 minutes`);
    await advance(100);
    assert.equal(held.ended?.message, longWait, `${path} is cancelled at 10 minutes`);
    assert.equal(timers.size, 0);
  }
  return "answering a request for approval waits past 15 s for the agent's answer";
}

// The first case runs when none is named.
const run = {
  unreachable: unreachableOrCancelled, "held-back": heldBackPastItsLimit,
  "slow-state": slowState, "slow-resume": slowResume, "slow-approval": slowApproval,
}[process.argv[3] ?? "unreachable"];
assert(run, `unknown case ${process.argv[3]}`);
run().then((said) => console.log(`ok: ${said}`)).catch((err) => {
  console.error(err);
  process.exit(1);
});
