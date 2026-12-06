// Live updates a relay holds back (#1080): the page loads its state without waiting for the
// stream, says "Live updates delayed" when the stream hasn't opened within 5 s or goes silent,
// refreshes the state every 10 s while the tab is shown, keeps trying the stream, and opens a
// stream the agent ended again at once. Runs ui/app.js's live updates, startSession and
// connectPrivateChat with a fake clock and fake EventSource.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2] ?? path.join(__dirname, "..", "ui", "app.js"), "utf8");
const eol = String.fromCharCode(10);
const section = (start, end) => {
  const from = app.indexOf(start);
  const to = app.indexOf(end, from);
  assert(from >= 0 && to > from, `read ${start} from the web UI`);
  return app.slice(from, to);
};
const fn = (head) => `${head}${app.split(head)[1].split(`${eol}}`)[0]}${eol}}`;
const settle = () => new Promise((resolve) => setImmediate(resolve));
const DELAYED = "Live updates delayed: refreshing every 10 s";

/** Timers that run only as the test moves the time on. */
function fakeClock() {
  let now = 0;
  let next = 1;
  const timers = new Map();
  const add = (callback, ms, every) => {
    timers.set(next, { callback, at: now + ms, every });
    return next++;
  };
  return {
    setTimeout: (callback, ms) => add(callback, ms),
    setInterval: (callback, ms) => add(callback, ms, ms),
    clearTimeout: (id) => timers.delete(id),
    clearInterval: (id) => timers.delete(id),
    async advance(ms) {
      const end = now + ms;
      for (;;) {
        const due = [...timers].filter(([, t]) => t.at <= end).sort(([, a], [, b]) => a.at - b.at)[0];
        if (!due) break;
        const [id, timer] = due;
        now = timer.at;
        if (timer.every) timer.at += timer.every;
        else timers.delete(id);
        timer.callback();
        await settle();
      }
      now = end;
      await settle();
    },
  };
}

function page() {
  const clock = fakeClock();
  const sources = [];
  const seen = { state: 0, chat: 0, toasts: [], feed: [] };
  const agent = { feed: ["first"] };
  const label = { textContent: "Connecting…" };
  const pill = { dataset: {}, title: "", querySelector: (sel) => { assert.equal(sel, ".label"); return label; } };
  const visibility = [];
  const document = {
    visibilityState: "visible",
    addEventListener(type, listener) { assert.equal(type, "visibilitychange"); visibility.push(listener); },
    activeElement: null,
    querySelectorAll: () => [],
  };
  const nodes = {
    "#net-status": pill, "#update-banner": { hidden: true },
    'meta[name="proofkin-version"]': { content: "0.53.0" },
  };
  class EventSource {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSED = 2;
    constructor(url) {
      this.url = url;
      this.readyState = EventSource.CONNECTING;
      this.listeners = {};
      sources.push(this);
    }
    addEventListener(type, listener) { (this.listeners[type] ??= []).push(listener); }
    close() { this.readyState = EventSource.CLOSED; }
    open() { this.readyState = EventSource.OPEN; this.onopen(); }
    emit(type) { for (const listener of this.listeners[type] ?? []) listener({ data: "{}" }); }
  }
  const noop = () => {};
  const context = {
    ...clock, document, EventSource,
    signIn: Promise.resolve(null), authLost: false, token: "tab-session",
    state: {}, chat: { history: new Map(), drafts: new Map(), active: "all" },
    $: (sel) => nodes[sel],
    api: async (route, options) => {
      if (route === "/api/private-chat") {
        seen.chat++;
        return [];
      }
      assert.equal(route, "/api/state");
      assert.equal(options.cache, "no-store");
      seen.state++;
      return {
        seq: seen.state, me: { name: "boss", version: "0.53.0" }, peers: [], trusted: [],
        squads: [], feed: [...agent.feed], tasks: [], ignored: [], approvals: [],
      };
    },
    fetch: async () => ({ status: 200 }),
    toast: (text) => seen.toasts.push(text),
    renderMe: () => {
      pill.dataset.state = "online";
      label.textContent = "Online";
    },
    renderFeed: () => { seen.feed = context.state.feed; },
    rememberPrivate: noop, renderPlanDraftModels: noop, renderPeers: noop, renderTasks: noop,
    renderApprovals: noop, loadAudit: noop, loadRuns: noop, loadOps: noop, loadSchedules: noop,
    loadAutoResume: noop, loadDelegateSetting: noop, loadMergeSetting: noop, loadMergeQueueSetting: noop,
    loadMergeFreezeSetting: noop, loadCancelCiSetting: noop,
    loadChecksSetting: noop, loadUpgradeSettings: noop, loadKeepAwake: noop, loadAgentLimits: noop, loadPeerReviews: noop, loadTools: noop, loadWorkers: noop,
    loadConnect: noop, loadFactory: noop, loadInvites: noop, loadPlaybooks: async () => {},
    loadSkills: async () => {}, loadGithub: async () => {}, loadWorkiq: async () => {},
    loadTracker: async () => {},
  };
  const { startSession } = vm.runInNewContext([
    'const PRIVATE_CHAT = "/api/private-chat";',
    section("// ---------- live updates ----------", "// ---------- wiring ----------"),
    fn("function connectPrivateChat() {"),
    fn("async function startSession() {"),
    ";({ startSession })",
  ].join(eol), context);
  const streams = () => sources.filter((s) => s.url.startsWith("/api/events?"));
  const chats = () => sources.filter((s) => s.url.startsWith("/api/private-chat/events?"));
  const visible = async (shown) => {
    document.visibilityState = shown ? "visible" : "hidden";
    for (const listener of visibility) listener();
    await settle();
  };
  return {
    clock, seen, agent, pill, label, streams, chats, visible,
    start: async () => { await startSession(); await settle(); },
  };
}

async function neverOpens() {
  const tab = page();
  await tab.start();
  assert.equal(tab.streams().length, 1);
  assert.equal(tab.seen.state, 1, "the state loads as the page starts, before the stream opens");
  assert.deepEqual(tab.seen.feed, ["first"]);

  await tab.clock.advance(4900);
  assert.notEqual(tab.label.textContent, DELAYED, "the stream has 5 s to open");
  assert.equal(tab.seen.state, 1);
  await tab.clock.advance(1100);
  assert.equal(tab.label.textContent, DELAYED, "within 6 s the page says live updates are delayed");
  assert.equal(tab.pill.dataset.state, "delayed");
  assert.equal(tab.seen.state, 2, "the state is read again as soon as updates are delayed");
  assert.equal(tab.streams().length, 2, "a new stream is tried in the background");
  assert.equal(tab.streams()[0].readyState, 2, "the stream held back is closed");
  assert.equal(tab.chats().length, 2, "so is the private chat's, which never opened either");
  assert.equal(tab.seen.toasts.length, 0);

  // A change on the agent shows with the next refresh, every 10 s, and the pill stays delayed.
  tab.agent.feed.push("second");
  await tab.clock.advance(10000);
  assert.equal(tab.seen.state, 3);
  assert.deepEqual(tab.seen.feed, ["first", "second"]);
  assert.equal(tab.label.textContent, DELAYED);
  await tab.clock.advance(10000);
  assert.equal(tab.seen.state, 4);
  // A new stream is tried every 30 s while none opens.
  await tab.clock.advance(10000);
  assert.equal(tab.streams().length, 3);
  assert.equal(tab.streams()[1].readyState, 2);

  // A stream opens: the refreshing stops and the pill is live again.
  tab.streams().at(-1).open();
  await tab.clock.advance(0);
  const loaded = tab.seen.state;
  assert.equal(loaded, 6, "the opened stream reloads the state");
  assert.equal(tab.pill.dataset.state, "online");
  assert.equal(tab.label.textContent, "Online");
  for (let i = 0; i < 4; i++) {
    await tab.clock.advance(15000);
    tab.streams().at(-1).emit("keepalive");
  }
  assert.equal(tab.seen.state, loaded, "no refreshes while the stream is live");
  assert.equal(tab.streams().length, 3, "an open stream with keepalives is kept");
  assert.equal(tab.label.textContent, "Online");

  // An open stream that sends nothing, not even a keepalive, for two keepalive periods.
  await tab.clock.advance(29000);
  assert.equal(tab.label.textContent, "Online");
  await tab.clock.advance(1000);
  assert.equal(tab.label.textContent, DELAYED, "a silent stream counts as delayed too");
  assert.equal(tab.seen.state, loaded + 1);
  assert.equal(tab.streams().length, 4);
}

async function hidden() {
  const tab = page();
  await tab.start();
  await tab.clock.advance(5000);
  assert.equal(tab.label.textContent, DELAYED);
  assert.equal(tab.seen.state, 2);

  await tab.visible(false);
  await tab.clock.advance(60000);
  assert.equal(tab.seen.state, 2, "no refreshes while the tab is hidden");
  assert.equal(tab.seen.chat, 1, "nor of the private chat");

  await tab.visible(true);
  assert.equal(tab.seen.state, 3, "shown again, the tab refreshes at once");
  await tab.clock.advance(10000);
  assert.equal(tab.seen.state, 4, "and every 10 s from then on");
}

async function reopen() {
  const tab = page();
  await tab.start();
  tab.streams()[0].open();
  tab.chats()[0].open();
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 2);
  assert.equal(tab.seen.chat, 1);

  // The agent ends both streams once their lifetime is up; a change is made meanwhile.
  tab.agent.feed.push("made while the stream was closed");
  tab.streams()[0].emit("reopen");
  tab.chats()[0].emit("reopen");
  assert.equal(tab.streams()[0].readyState, 2);
  assert.equal(tab.streams().length, 2, "the page opens the stream again at once");
  assert.equal(tab.chats()[0].readyState, 2);
  assert.equal(tab.chats().length, 2, "and the private chat's");
  tab.streams()[1].open();
  tab.chats()[1].open();
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 3, "the reopened stream reloads the state");
  assert.equal(tab.seen.chat, 2, "and the private chat catches up");
  assert.deepEqual(tab.seen.feed, ["first", "made while the stream was closed"]);
  assert.equal(tab.label.textContent, "Online");
  assert.equal(tab.seen.toasts.length, 0);

  // A reopen from a stream already replaced does nothing.
  tab.streams()[0].emit("reopen");
  assert.equal(tab.streams().length, 2);
}

const run = { "never-opens": neverOpens, hidden, reopen }[process.argv[3]];
assert(run, `unknown case ${process.argv[3]}`);
run().then(
  () => console.log(`ok: ${process.argv[3]}`),
  (err) => {
    console.error(err);
    process.exitCode = 1;
  },
);
