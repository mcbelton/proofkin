// The page's requests (api() in ui/app.js, and the download buttons that read the answer
// themselves): one that no answer came back to says the page can't
// reach the agent, not the browser's "Failed to fetch"; one the page cancelled stays cancelled.
// One that hasn't answered within its limit (15 s, longer for requests known to be slow) is
// cancelled, so the browser never sends it later, and says the browser is waiting for a free
// connection (#2020); one that fails sooner says its own error.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");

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
}, statement("const SESSION_ENDED"), statement("const UNREACHABLE"), statement("const CONNECTION_WAIT"));
page.showAuthError = () => {};
const unreachable = vm.runInContext("UNREACHABLE", page);
const waiting = "The browser is waiting for a free connection to Proofkin; close other Proofkin tabs and try again.";

/** An answer that never comes, as for a request the browser holds back: it fails once the
 * request is cancelled, as fetch does. */
const heldBack = (options) => new Promise((_, reject) => {
  options.signal.addEventListener("abort", () => reject(new DOMException("The operation was aborted.", "AbortError")));
});
const ok = { status: 200, ok: true, json: async () => ({ saved: true }) };

/** Sends a request to `path` the agent never answers; returns how it ended, once `ms` passed. */
async function holdBack(path, ms) {
  answer = heldBack;
  let ended = null;
  page.api(path, { method: "PUT", body: "{}" }).then(() => { ended = "answered"; }, (err) => { ended = err; });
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
  assert.equal(held.ended?.message, waiting);
  assert.equal(timers.size, 0);

  // Requests known to do slow work wait 10 minutes; checks tried once wait as long as they run.
  for (const path of ["/api/plans/draft", "/api/repos/app/sync", "/api/tracker/items?state=open", "/api/factory/drafts"]) {
    held = await holdBack(path, 15000);
    assert.equal(held.ended, null, `${path} waits past 15 s`);
    await advance(10 * 60 * 1000 - 15000);
    assert.equal(held.ended?.message, waiting, `${path} waits 10 minutes`);
  }
  held = await holdBack("/api/shares/app/checks/try", 60 * 60 * 1000);
  assert.equal(held.ended, null, "checks tried once keep no limit");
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
  const button = { disabled: false };
  const download = page.downloadRun("run-1", button);
  await advance(0);
  assert.equal(button.disabled, true);
  await advance(15000);
  await download;
  assert.equal(sent.at(-1).path, "/api/runs/run-1/file");
  assert.equal(sent.at(-1).options.signal.aborted, true, "the download is cancelled, so it is never sent later");
  assert.equal(button.disabled, false, "the download button comes back");
  assert.deepEqual(toasts, [{ message: waiting, kind: "error" }]);
  assert.equal(timers.size, 0);
  return "a request held back past its limit is cancelled and says why; one that fails sooner says its own error";
}

// The first case runs when none is named.
const run = { unreachable: unreachableOrCancelled, "held-back": heldBackPastItsLimit }[process.argv[3] ?? "unreachable"];
assert(run, `unknown case ${process.argv[3]}`);
run().then((said) => console.log(`ok: ${said}`)).catch((err) => {
  console.error(err);
  process.exit(1);
});
