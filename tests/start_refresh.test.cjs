// When Get started reads its steps (GET /api/start; ui/start.js, #3180), run by tests/ui.rs, on
// the small fake page of tests/fake-page.cjs with app.js's own functions and state
// (tests/app-loader.cjs) and its live events' entry, receiveEvent (ui/app/70-live.js):
// - no view change reads them, only the page load and the Start page as it opens;
// - shown, the page reads them again on the live events that change them (a sign-in or a folder
//   linked, a peer joining the allowlist), once for events that come together, and otherwise
//   every 30 s, not every 5 s; the new steps show as before;
// - it reads nothing while the tab is hidden, reads them at once when it is shown again, and
//   stops once the page closes;
// - until the agent has worked the steps out, the page load asks again, one try at a time and
//   none while the tab is hidden.
//
//   node tests/start_refresh.test.cjs
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const stored = new Map();
const sandbox = loadApp({
  document,
  Node,
  HTMLElement: Element,
  console,
  localStorage: {
    getItem: (k) => stored.get(k) ?? null,
    setItem: (k, v) => stored.set(k, String(v)),
    removeItem: (k) => stored.delete(k),
  },
}, statement("const state ="), statement("let heldEvents"), statement("let snapshotSeq"),
statement("const STATE_EVENTS"), statement("const LOAD_KEEPS"), statement("let authLost"));
mount(index, "a", 'class="btn small" id="start-open"');
mount(index, "section", 'class="start-page" id="start"');
vm.runInContext(fs.readFileSync(path.join(ui, "start.js"), "utf8"), sandbox, { filename: "start.js" });

// The agent's steps: all done but the last, until `left` says otherwise; none worked out yet
// while `pending`.
let left = 1;
let pending = false;
const asked = [];
const ids = ["provider", "github", "repository", "machines", "build"];
Object.assign(sandbox, {
  api: async (url) => {
    asked.push(url);
    assert.equal(url, "/api/start");
    return {
      ...(pending ? { state_at_ms: null, state_refreshing: true } : {}),
      show: false,
      facts: {
        profile: "boss", providers: ["copilot"], github: { user: "alice", host: "github.com", scopes: ["repo", "workflow"] },
        folders: [{ name: "app", repo: "acme/app", checks: { test: "npm test" } }], here: true, limits: "tasks at once: 2",
        workers: [], invites: 0, sessions: 0,
      },
      accounts: [],
      scopes: ["repo", "workflow"],
      steps: ids.map((id, i) => ({ id, title: `Step ${id}`, why: `Why ${id}.`, done: i < ids.length - left, detail: "Detail" })),
    };
  },
  // What the other live events draw isn't this test's.
  applyEvent: () => {},
});
vm.runInContext("heldEvents = null;", sandbox);
const S = vm.runInContext("({ state, receiveEvent, initStart })", sandbox);
S.state.trusted = [{ id: "peer-1", name: "builder-one" }];

// The window: its address (hashchange as it changes), its timers, and the tab's visibility.
let hash = "#settings/folders";
const onHash = [];
const onVisibility = [];
let nextTimer = 1;
const timers = new Map();
const win = {
  location: {
    get hash() {
      return hash;
    },
    set hash(value) {
      const next = value === "" || value === "#" ? "" : value;
      if (next === hash) return;
      hash = next;
      for (const fn of onHash) fn();
    },
  },
  addEventListener: (type, fn) => {
    if (type === "hashchange") onHash.push(fn);
  },
  setInterval: () => 0,
  clearInterval: () => {},
  setTimeout: (fn, ms) => {
    timers.set(nextTimer, { fn, ms });
    return nextTimer++;
  },
  clearTimeout: (id) => timers.delete(id),
  document: {
    visibilityState: "visible",
    addEventListener: (type, fn) => {
      if (type === "visibilitychange") onVisibility.push(fn);
    },
  },
};
const settle = async () => {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setImmediate(resolve));
};
/** The waits of the timers set, in the order they were. */
const waits = () => [...timers.values()].map((t) => t.ms);
/** Runs the timers that wait `ms`, then lets the reads they start end. */
async function run(ms) {
  for (const [id, timer] of [...timers]) {
    if (timer.ms !== ms) continue;
    timers.delete(id);
    timer.fn();
  }
  await settle();
}
let seq = 0;
const live = (msg) => S.receiveEvent({ seq: ++seq, ...msg });
async function visibility(state) {
  win.document.visibilityState = state;
  for (const fn of onVisibility) fn();
  await settle();
}

async function main() {
  // The agent hasn't worked the steps out yet: the page load asks again as the agent's start
  // event says it has, or after a while if the event came before the stream opened (#3182), one
  // try waiting at a time, and none while the tab is hidden; shown again, it asks at once.
  const RETRY = vm.runInContext("START_RETRY_MS", sandbox);
  pending = true;
  S.initStart(win);
  await settle();
  assert.deepEqual(asked, ["/api/start"]);
  assert.deepEqual(waits(), [RETRY], "it asks again once the agent says, not every 300 ms");
  await visibility("hidden");
  assert.deepEqual(waits(), [], "a hidden tab doesn't ask again");
  await visibility("visible");
  assert.equal(asked.length, 2, "shown again, it asks at once");
  assert.deepEqual(waits(), [RETRY]);
  live({ type: "start" });
  await settle();
  assert.equal(asked.length, 3, "the start event reads the steps at once");
  assert.deepEqual(waits(), [RETRY]);
  pending = false;
  await run(RETRY);
  assert.equal(asked.length, 4);
  // From here, the reads count from the one that loaded the steps.
  asked.splice(0, 3);
  assert.deepEqual(asked, ["/api/start"], "the page load reads the steps until it has them");
  assert.deepEqual(waits(), [], "off the Start page, nothing reads them later");

  // Views change: none reads the steps, each #settings/... view included.
  for (const view of ["#settings/workers", "#settings/github", "", "#plans", "#settings/folders"]) {
    win.location.hash = view;
    await settle();
  }
  // Nor do the events that change them while the page isn't shown.
  live({ type: "start" });
  live({ type: "peers", trusted: [{ id: "peer-2", name: "builder-two" }] });
  await settle();
  assert.deepEqual(asked, ["/api/start"], "a view change or an event off the page reads nothing");
  assert.deepEqual(waits(), []);

  // The Start page reads them as it opens, then polls every 30 s.
  win.location.hash = "#start";
  await settle();
  assert.equal(asked.length, 2);
  assert.deepEqual(waits(), [30000], "it polls every 30 s, not every 5 s");
  assert.equal($("#start-summary").textContent, "4 of 5 steps done.");

  // A sign-in or a folder linked (start) and the other events that change the steps, coming
  // together: one read, and the poll waits 30 s from it. The new steps show.
  left = 0;
  live({ type: "start" });
  live({ type: "tools" });
  live({ type: "start" });
  assert.deepEqual(waits(), [30000, 300]);
  await run(300);
  assert.equal(asked.length, 3, "events that come together read the steps once");
  assert.deepEqual(waits(), [30000]);
  assert.equal($("#start-summary").textContent, "All steps done: the lead drafts your plans on the Lead tab.");

  // Events that don't change the steps read nothing: a peers event of the same allowlist (a
  // peer busy), the feed, the operations.
  live({ type: "peers", trusted: [{ id: "peer-1", name: "builder-one", busy: true }] });
  live({ type: "feed", item: { kind: "system", text: "hi" } });
  live({ type: "ops" });
  assert.deepEqual(waits(), [30000]);
  // A peer joining the allowlist does.
  const joined = [{ id: "peer-1", name: "builder-one" }, { id: "peer-2", name: "builder-two" }];
  S.state.trusted = joined;
  live({ type: "peers", trusted: joined });
  await run(300);
  assert.equal(asked.length, 4, "a peer joining reads the steps again");
  live({ type: "peers", trusted: joined });
  assert.deepEqual(waits(), [30000], "the same allowlist again reads nothing");

  // The poll, with no event.
  await run(30000);
  assert.equal(asked.length, 5);
  assert.deepEqual(waits(), [30000]);

  // A hidden tab reads nothing; shown again, it reads the steps at once and polls again.
  await visibility("hidden");
  assert.deepEqual(waits(), [], "a hidden tab stops reading");
  live({ type: "start" });
  assert.deepEqual(waits(), []);
  await visibility("visible");
  await run(300);
  assert.equal(asked.length, 6, "shown again, the tab reads the steps at once");
  assert.deepEqual(waits(), [30000]);

  // Closed, the page stops reading.
  win.location.hash = "#settings/folders";
  await settle();
  assert.deepEqual(waits(), [], "the closed page stops reading");
  live({ type: "start" });
  assert.deepEqual(waits(), []);
  assert.equal(asked.length, 6);
  console.log("ok: Get started reads its steps only while shown, on the events that change them and every 30 s");
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
