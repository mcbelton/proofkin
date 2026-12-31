// Live updates a relay holds back (#1080): the page loads its state without waiting for the
// stream, says "Live updates delayed" when the stream hasn't opened within 5 s or goes silent,
// refreshes the state every 10 s while the tab is shown, keeps trying the stream, and opens a
// stream the agent ended again at once. The private chat's messages come on that one stream
// (#2020), and a hidden tab closes it: shown again, it opens it and reads again what it shows.
// Runs ui/app.js's live updates and startSession with a fake clock and fake EventSource.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const eol = String.fromCharCode(10);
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

function page({ hidden = false } = {}) {
  const clock = fakeClock();
  const sources = [];
  const seen = { state: 0, chat: 0, skills: 0, chatShown: 0, remembered: [], toasts: [], feed: [] };
  const agent = { feed: ["first"] };
  const label = { textContent: "Connecting…" };
  const pill = { dataset: {}, title: "", querySelector: (sel) => { assert.equal(sel, ".label"); return label; } };
  const visibility = [];
  const document = {
    visibilityState: hidden ? "hidden" : "visible",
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
    // The agent's opened event (#3182): the stream starts after event `seq`, by default one the
    // page has missed, so it reads its state again.
    opened(seq = 1e9) { this.emit("opened", JSON.stringify({ type: "opened", seq })); }
    emit(type, data = "{}") { for (const listener of this.listeners[type] ?? []) listener({ data }); }
  }
  const noop = () => {};
  const chat = { history: new Map([[1, { id: 1 }]]), drafts: new Map(), active: "all" };
  const context = Object.assign(loadApp({}), {
    ...clock, document, EventSource, structuredClone,
    signIn: Promise.resolve(null), authLost: false, token: "tab-session",
    state: {}, chat,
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
    rememberPrivate: (items, live = false) => seen.remembered.push({ items, live }),
    chatReloadPrivate: () => seen.chatShown++,
    renderPlanDraftModels: noop, renderPeers: noop, renderTasks: noop,
    // The chat's Ask conversation and kept conversations (tests/chat_conversations.test.cjs and
    // tests/chat_workiq.test.cjs) aren't on this page.
    syncAskTurns: noop, loadChats: noop, loadChatSettings: noop,
    renderApprovals: noop, loadAudit: noop, loadRuns: noop, loadOps: noop, loadSchedules: noop, liveScheduleSettings: noop,
    loadAutoResume: noop, loadDelegateSetting: noop, loadMergeSetting: noop, loadMergeQueueSetting: noop,
    loadMergeFreezeSetting: noop, loadLessonsPulls: noop, loadDepsPulls: noop, loadCancelCiSetting: noop,
    loadChecksSetting: noop, loadUpgradeSettings: noop, loadKeepAwake: noop, loadAgentLimits: noop, loadPeerReviews: noop, loadTools: noop, loadWorkers: noop,
    loadConnect: noop, loadFactory: noop, loadInvites: noop, loadPlaybooks: async () => {},
    loadSkills: async () => { seen.skills++; }, loadGithub: async () => {}, loadWorkiq: async () => {},
    loadTracker: async () => {},
  });
  vm.runInContext([
    'const PRIVATE_CHAT = "/api/private-chat";',
    slice("// ---------- live updates ----------", "// ---------- wiring ----------"),
  ].join(eol), context);
  const { startSession } = context;
  const streams = () => sources.filter((s) => s.url.startsWith("/api/events?"));
  const open = () => sources.filter((s) => s.readyState !== EventSource.CLOSED);
  const visible = async (shown) => {
    document.visibilityState = shown ? "visible" : "hidden";
    for (const listener of visibility) listener();
    await settle();
  };
  return {
    clock, seen, agent, chat, pill, label, sources, streams, open, visible,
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
  assert.equal(tab.open().length, 1, "the tab holds one stream, the private chat's messages on it too");
  assert.equal(tab.seen.chat, 1, "the private chat is read again with the state");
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
  tab.streams().at(-1).opened();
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
  tab.streams()[0].opened();
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 2);
  assert.equal(tab.seen.chat, 1);

  // The agent ends the stream once its lifetime is up; a change is made meanwhile.
  tab.agent.feed.push("made while the stream was closed");
  tab.streams()[0].emit("reopen");
  assert.equal(tab.streams()[0].readyState, 2);
  assert.equal(tab.streams().length, 2, "the page opens the stream again at once");
  assert.equal(tab.sources.length, 2, "and no stream of the private chat's own");
  tab.streams()[1].open();
  tab.streams()[1].opened();
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 3, "the reopened stream reloads the state");
  assert.equal(tab.seen.chat, 2, "and the private chat catches up");
  assert.deepEqual(tab.seen.feed, ["first", "made while the stream was closed"]);
  assert.equal(tab.label.textContent, "Online");
  assert.equal(tab.seen.toasts.length, 0);

  // A reopen from a stream already replaced does nothing.
  tab.streams()[0].emit("reopen");
  assert.equal(tab.streams().length, 2);

  // Reopened with nothing missed (#3182): the stream starts after the event the state was read
  // at, so the page reads nothing again but the private chat, which has a channel of its own.
  tab.streams()[1].emit("reopen");
  tab.streams()[2].open();
  tab.streams()[2].opened(3);
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 3, "nothing missed: the state isn't read again");
  assert.equal(tab.seen.chat, 3);
  assert.equal(tab.label.textContent, "Online");
}

/** A hidden tab holds no stream (#2020): it closes it as it is hidden, opens no other while
 * hidden, and shown again opens one, whose open reads again the state, the skills, the private
 * chat (its history from scratch, as the agent may have restarted) and the conversation shown.
 * A reconnect after an error catches up the same way. The private chat's messages come on the
 * page's stream, and its refresh reads its history again. A tab opened hidden opens its stream
 * once it is shown. */
async function hiddenTab() {
  const tab = page();
  await tab.start();
  tab.streams()[0].open();
  tab.streams()[0].opened();
  await tab.clock.advance(0);
  assert.deepEqual([tab.seen.state, tab.seen.chat, tab.seen.chatShown], [2, 1, 1]);
  const skills = tab.seen.skills;

  tab.streams()[0].emit("private-chat", JSON.stringify({ id: 7, text: "lunch?" }));
  assert.equal(JSON.stringify(tab.seen.remembered.at(-1)), JSON.stringify({ items: [{ id: 7, text: "lunch?" }], live: true }),
    "a private chat message on the page's stream shows as it comes");
  tab.streams()[0].emit("private-chat-refresh", "history");
  await tab.clock.advance(0);
  assert.equal(tab.seen.chat, 2, "a page too slow to keep up reads the private chat again");
  assert.equal(tab.seen.chatShown, 2);

  await tab.visible(false);
  assert.equal(tab.streams()[0].readyState, 2, "hidden, the tab closes its stream");
  assert.equal(tab.open().length, 0);
  await tab.clock.advance(120000);
  assert.equal(tab.sources.length, 1, "and opens none while hidden, not even when its watches would");
  assert.equal(tab.label.textContent, "Online", "a hidden tab's stream isn't delayed: it is closed");
  assert.equal(tab.seen.state, 2);

  // Changed while hidden; shown again, the tab opens its stream, which reads it all again.
  tab.agent.feed.push("made while the tab was hidden");
  tab.chat.history.set(2, { id: 2 });
  await tab.visible(true);
  assert.equal(tab.streams().length, 2, "shown again, the tab opens its stream");
  assert.equal(tab.open().length, 1);
  tab.streams()[1].open();
  tab.streams()[1].opened();
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 3);
  assert.deepEqual(tab.seen.feed, ["first", "made while the tab was hidden"]);
  assert.equal(tab.seen.chat, 3, "the private chat's messages are read again");
  assert.equal(tab.chat.history.size, 0, "from scratch: an agent's restart starts its message IDs over");
  assert.equal(tab.seen.chatShown, 3, "and the conversation shown");
  assert.equal(tab.seen.skills, skills + 1, "and the skills, whose events a hidden tab misses");
  await tab.visible(true);
  assert.equal(tab.streams().length, 2, "a shown tab with its stream opens no other");

  // The browser reconnects after an error: the open catches up the same way.
  tab.streams()[1].onerror();
  tab.streams()[1].open();
  await tab.clock.advance(0);
  assert.deepEqual([tab.seen.state, tab.seen.chat], [4, 4]);
  tab.agent.feed.push("missed before the native reconnect");
  tab.streams()[1].opened(5);
  await tab.clock.advance(0);
  assert.equal(tab.seen.state, 5, "the cached state on reconnect predated the stream's watermark");
  assert.equal(tab.seen.feed.at(-1), "missed before the native reconnect");
  assert.equal(tab.seen.toasts.length, 0);

  const later = page({ hidden: true });
  await later.start();
  assert.equal(later.seen.state, 1, "a tab opened hidden loads its state");
  assert.equal(later.sources.length, 0, "but opens no stream while hidden");
  await later.visible(true);
  assert.equal(later.streams().length, 1, "and opens it once shown");
}

const run = { "never-opens": neverOpens, hidden, reopen, "hidden-tab": hiddenTab }[process.argv[3]];
assert(run, `unknown case ${process.argv[3]}`);
run().then(
  () => console.log(`ok: ${process.argv[3]}`),
  (err) => {
    console.error(err);
    process.exitCode = 1;
  },
);
