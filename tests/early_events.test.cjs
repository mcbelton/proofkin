// The page's live stream before its first state: through a Dev Tunnel a peers event can arrive
// before GET /api/state answers (state.me is still null). Runs ui/app.js's live updates and
// connected peer cards, with ui/menu.js, as tests/ui.rs loads them.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, plainReconcile, slice } = require("./app-loader.cjs");

const menu = fs.readFileSync(path.join(__dirname, "..", "ui", "menu.js"), "utf8");
const peerCards = slice("const peerUpgradePending =", "function resolvedRefusal(");
const taskUpdates = slice("function upsertTask(", "async function cancelTask(");
const liveUpdates = slice("// ---------- live updates ----------", "// ---------- wiring ----------");
/// app.js's functions, then the test's page and fakes, then `code` (redeclaring its own).
const pageWith = (context, code) => {
  const page = Object.assign(loadApp({}), context);
  return vm.runInContext(code, page);
};
const version = "0.51.0";

const list = () => ({
  rows: [],
  textContent: "",
  append(...rows) { this.rows.push(...rows); },
  replaceChildren() { this.rows = []; },
  setAttribute() {},
});
const text = (n) => typeof n === "string" ? n : (n.attrs.text ?? "") + n.children.map(text).join("");
const find = (n, tag) => typeof n === "string" ? [] :
  [...(n.tag === tag ? [text(n)] : []), ...n.children.flatMap((c) => find(c, tag))];
// The upgrade commands on a card, less the control hint's (tests/peer-control-hint.test.cjs).
const upgradeCommands = (card) => find(card, "code").filter((c) => c.includes("upgrade"));

// A v0.50 peer behind this v0.51 boss: it takes upgrade requests but this boss may not ask.
const olderPeer = {
  id: "worker", short: "worker", name: "worker", capabilities: [], version: "0.50.0",
  older_than_boss: true, upgrade_to: version, upgrade_requests: true, can_upgrade: false,
};

function earlyPage() {
  const nodes = {
    "#peer-list": list(), "#peer-count": list(), "#trust-list": list(),
    "#update-banner": { hidden: true }, 'meta[name="proofkin-version"]': { content: version },
  };
  const state = { me: null, peers: [], trusted: [], ignored: [], feed: [], tasks: [] };
  const seen = { peerRenders: [], taskRenders: [], answer: null, timers: [] };
  let source;
  const listeners = {};
  const noop = () => {};
  const context = {
    state, authLost: false, token: "test-session", reconcileList: plainReconcile,
    // The chat's Ask conversation (tests/chat_conversations.test.cjs), with no question asked.
    chat: { thread: { id: null, conversation: null, turns: [] } },
    $: (sel) => nodes[sel],
    el: (tag, attrs, ...children) => ({
      tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
    }),
    EventSource: class {
      static CLOSED = 2;
      constructor() { source = this; }
      addEventListener(type, listener) { listeners[type] = listener; }
      close() {}
    },
    // Timers run only when a test runs them: the stream's open and silence watches don't fire
    // here (tests/stream_delay.test.cjs).
    setTimeout: (fn, ms) => seen.timers.push({ fn, ms }), clearTimeout() {}, setInterval: () => 0, clearInterval() {},
    api: (route) => {
      assert.equal(route, "/api/state");
      return new Promise((resolve) => { seen.answer = resolve; });
    },
    toast: (message) => assert.fail(message),
    seenRender: () => seen.peerRenders.push(state.me?.name ?? null),
    avatar: () => null, loadBadge: () => null, machineLine: () => null,
    peerReportsPause: () => false, hideResolvedRefusals: noop, renderTaskOptions: noop,
    syncEditorModels: noop, renderMe: noop, renderPlanDraftModels: noop, renderFeed: noop,
    renderTasks: () => seen.taskRenders.push(Array.from(state.tasks, (t) => `${t.id}:${t.status}`)),
    // The chat's Ask conversation and kept conversations (tests/chat_conversations.test.cjs and
    // tests/chat_workiq.test.cjs), the private chat and the skills aren't on this page.
    syncAskTurns: noop, loadChats: noop, loadChatSettings: noop, catchUpPrivateChat: noop, loadSkills: async () => {},
    renderApprovals: noop, renderSquads: noop, renderWorkers: noop,
    redrawChats: noop, loadAudit: noop, loadRuns: noop, loadOps: noop, loadSchedules: noop, liveScheduleSettings: noop,
    loadAutoResume: noop, loadDelegateSetting: noop, loadMergeSetting: noop, loadMergeQueueSetting: noop,
    loadMergeFreezeSetting: noop, loadLessonsPulls: noop, loadDepsPulls: noop, loadCancelCiSetting: noop,
    loadChecksSetting: noop, loadUpgradeSettings: noop, loadKeepAwake: noop, loadAgentLimits: noop, loadPeerReviews: noop, loadTools: noop, loadWorkers: noop,
    loadConnect: noop, loadFactory: noop, loadInvites: noop,
  };
  // Count each draw of the peer cards, with the boss's name the page had then.
  const page = Object.assign(loadApp({}), context);
  vm.runInContext(`${menu};${peerCards};${taskUpdates};${liveUpdates};
    const drawPeers = renderPeers;
    renderPeers = () => { seenRender(); drawPeers(); };
    connectEvents();`, page);

  // The tunnel opens the stream with its first events: GET /api/state is still on its way.
  source.onopen();
  assert.equal(typeof seen.answer, "function", "the page asks for its state when the stream opens");
  // Each event, then the frame that draws what it changed (#3184).
  const send = (event) => {
    source.onmessage({ data: JSON.stringify(event) });
    page.flushRedraws();
  };
  const answer = async (seq, tasks = []) => {
    seen.answer({
      seq, me: { name: "release-boss", version }, peers: [], trusted: [], squads: [],
      feed: [], tasks, ignored: [], approvals: [],
    });
    await new Promise((resolve) => setImmediate(resolve));
    page.flushRedraws();
  };
  const opened = (seq) => listeners.opened({ data: JSON.stringify({ type: "opened", seq }) });
  return { nodes, state, seen, send, answer, opened, page, reload: () => page.loadState() };
}

async function earlyPeers() {
  const { nodes, state, seen, send, answer } = earlyPage();
  const peersEvent = { type: "peers", seq: 2, peers: [olderPeer], trusted: [], ignored: [], squads: [] };
  assert.doesNotThrow(() => send(peersEvent));
  assert.deepEqual(seen.peerRenders, [], "the peers wait for the page's state");
  assert.deepEqual(state.peers, []);

  // The state was read before the peer connected: the peers event that came first is newer.
  await answer(1);
  assert.deepEqual(seen.peerRenders, ["release-boss", "release-boss"],
    "the state draws the cards, then the held peers event draws them again");
  assert.deepEqual(Array.from(state.peers, (p) => p.id), ["worker"]);
  const cards = nodes["#peer-list"].rows;
  assert.equal(cards.length, 1);
  assert.deepEqual(upgradeCommands(cards[0]), ["proofkin peers upgrades release-boss on"]);
  assert(text(cards[0]).includes("Turn on “Let release-boss upgrade this agent” and save."),
    text(cards[0]));

  // Once the state has loaded, the stream's events apply at once.
  send({ ...peersEvent, seq: 3, peers: [] });
  assert.equal(seen.peerRenders.length, 3);
  assert.equal(state.peers.length, 0);

  // While the peer restarts, the request is over but its pinned steps still wait.
  const restarting = { ...olderPeer, upgrade_status: "restarting", upgrade_wait: null,
    waiting_for_upgrade: [{ kind: "step", plan: 4, step: "build" }] };
  send({ ...peersEvent, seq: 4, peers: [restarting] });
  assert.match(text(nodes["#peer-list"].rows[0]), /step build of plan 4 waits for the upgrade/);
  send({ ...peersEvent, seq: 5, peers: [{ ...restarting, waiting_for_upgrade: [] }] });
  assert.doesNotMatch(text(nodes["#peer-list"].rows[0]), /step build/);
}

async function earlyTasks() {
  const { seen, send, answer, reload, state } = earlyPage();
  const task = (seq, id, status) => send({ type: "task", seq, task: { id, status } });
  task(4, 1, "running");
  task(5, 3, "running");
  task(6, 2, "running");
  task(7, 2, "waiting");
  assert.deepEqual(seen.taskRenders, [], "the events wait for the snapshot");

  await answer(5, [{ id: 1, status: "done" }, { id: 3, status: "running" }]);
  assert.deepEqual(seen.taskRenders, [["1:done", "3:running"], ["1:done", "3:running", "2:waiting"]],
    "only tasks newer than the snapshot are replayed, in order, and drawn once together");

  const shown = () => Array.from(state.tasks, (t) => `${t.id}:${t.status}`);
  // Runs the retry that waits `ms`, if any: whether there was one.
  const retry = (ms) => {
    const i = seen.timers.findIndex((t) => t.ms === ms);
    if (i < 0) return false;
    seen.answer = null;
    seen.timers.splice(i, 1)[0].fn();
    assert.equal(typeof seen.answer, "function", "the retry sends a request of its own");
    return true;
  };
  seen.timers.length = 0;
  const loading = reload();
  task(8, 3, "waiting");
  await answer(6, [{ id: 2, status: "running" }, { id: 4, status: "done" }]);
  await loading;
  assert.deepEqual(shown(), ["1:done", "3:waiting", "2:waiting"],
    "a background snapshot behind the stream cannot undo a drawn event or lose a held one");

  // Task 4 changed outside the page, and no event tells of it again.
  assert.ok(retry(1000));
  await answer(7, [{ id: 4, status: "done" }]);
  assert.deepEqual(shown(), ["1:done", "3:waiting", "2:waiting"], "still behind");
  assert.ok(retry(2000));
  const current = [{ id: 1, status: "done" }, { id: 2, status: "waiting" }, { id: 3, status: "waiting" }, { id: 4, status: "done" }];
  await answer(8, current);
  assert.deepEqual(shown(), ["1:done", "2:waiting", "3:waiting", "4:done"], "a snapshot as new as the events shows it");
  assert.ok(!retry(4000), "and ends the retries");

  // An agent whose snapshots stay behind isn't asked again and again.
  const behind = reload();
  await answer(7, []);
  await behind;
  for (const ms of [1000, 2000, 4000, 8000, 16000, 32000]) {
    assert.ok(retry(ms), `a retry after ${ms} ms`);
    await answer(7, []);
  }
  assert.ok(!seen.timers.some((t) => t.ms === 1000 || t.ms > 32000), "the retries are bounded");
  assert.equal(shown().length, 4);
}

/** The first state is older than the stream's `opened`, so the page reads it again. The events
 * the stream sent meanwhile stay held: the second state may cover no more than `opened`. */
async function openedAhead() {
  const { seen, send, answer, opened, state } = earlyPage();
  const task = (seq, id, status) => send({ type: "task", seq, task: { id, status } });
  opened(6);
  task(7, 1, "done");
  task(8, 2, "running");
  const first = seen.answer;
  await answer(5, [{ id: 1, status: "queued" }]);
  assert.notEqual(seen.answer, first, "a state older than the stream is read again");
  task(9, 3, "running");
  await answer(7, [{ id: 1, status: "done" }]);
  assert.deepEqual(Array.from(state.tasks, (t) => `${t.id}:${t.status}`), ["1:done", "2:running", "3:running"],
    "events held during the first read show, with those held during the second");
}

const RETRIES = [1000, 2000, 4000, 8000, 16000, 32000];
/** The retries that wait, by how long: not the frames that draw, nor the stream's watch. */
const waitingRetries = (seen) => seen.timers.map((t) => t.ms).filter((ms) => RETRIES.includes(ms));

/** The retries for a state behind the page: none reads while the tab is hidden, the one that came
 * due then reads once it shows, and after the last one another state behind starts none. */
async function chase() {
  const { seen, send, answer, page, reload, state } = earlyPage();
  const listeners = [];
  page.document = {
    hidden: false, visibilityState: "visible",
    addEventListener: (type, listener) => { if (type === "visibilitychange") listeners.push(listener); },
  };
  page.followTabVisibility();
  const show = (visible) => {
    Object.assign(page.document, { hidden: !visible, visibilityState: visible ? "visible" : "hidden" });
    for (const listener of listeners) listener();
  };
  const fire = (ms) => {
    const i = seen.timers.findIndex((t) => t.ms === ms);
    assert.ok(i >= 0, `a retry after ${ms} ms`);
    seen.answer = null;
    seen.timers.splice(i, 1)[0].fn();
  };
  const behind = async () => {
    const read = reload();
    await answer(2);
    await read;
  };
  await answer(1);
  send({ type: "task", seq: 5, task: { id: 1, status: "done" } });
  seen.timers.length = 0;

  await behind();
  show(false);
  fire(1000);
  assert.equal(seen.answer, null, "a retry due while the tab is hidden reads nothing");
  assert.deepEqual(waitingRetries(seen), [], "and waits on no timer");
  show(true);
  assert.equal(typeof seen.answer, "function", "it reads once the tab shows");
  await answer(2);

    for (const ms of RETRIES.slice(1)) {
    fire(ms);
    await answer(2);
  }
  await behind();
  await behind();
  assert.deepEqual(waitingRetries(seen), [], "the retries ended for good");
  assert.deepEqual(Array.from(state.tasks, (t) => `${t.id}:${t.status}`), ["1:done"]);

  // A state as new as the page shows, and the next one behind is retried again.
  const read = reload();
  await answer(5, [{ id: 1, status: "done" }, { id: 2, status: "running" }]);
  await read;
  assert.equal(state.tasks.length, 2);
  send({ type: "task", seq: 6, task: { id: 2, status: "running" } });
  await behind();
  fire(1000);
  assert.equal(typeof seen.answer, "function");
}

/** The Inbox's counts come with its events: a state read before them shows the rest of what it
 * brings, starts no retry and keeps the newer counts. */
async function inboxCounts() {
  const { seen, send, answer, reload, state } = earlyPage();
  await answer(1);
  seen.timers.length = 0;
  send({ type: "collection", collection: "inbox", version: 3, seq: 5, inbox_counts: { needs_you: 4 } });
  const read = reload();
  await answer(2, [{ id: 1, status: "done" }]);
  await read;
  assert.deepEqual(Array.from(state.tasks, (t) => t.id), [1], "the state shows");
  assert.equal(state.inboxCounts.needs_you, 4, "with the newer counts");
  assert.deepEqual(waitingRetries(seen), [], "and isn't read again");
}

function cardsWithoutMe() {
  const nodes = { "#peer-list": list(), "#peer-count": list(), "#trust-list": list() };
  const state = { peers: [olderPeer], trusted: [] };
  const renderPeers = pageWith({
    state, reconcileList: plainReconcile,
    $: (sel) => nodes[sel],
    el: (tag, attrs, ...children) => ({
      tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
    }),
    avatar: () => null, loadBadge: () => null, machineLine: () => null,
    peerReportsPause: () => false, hideResolvedRefusals() {}, renderTaskOptions() {},
    syncEditorModels() {},
  }, `${menu};${peerCards};renderPeers`);
  for (const me of [undefined, null]) {
    state.me = me;
    assert.doesNotThrow(renderPeers);
    const [card] = nodes["#peer-list"].rows;
    assert.deepEqual(upgradeCommands(card), ["proofkin peers upgrades BOSS on"]);
    assert(text(card).includes("Turn on the setting that lets this boss upgrade the agent and save. " +
      "Or, on its machine, run proofkin peers upgrades BOSS on, with this boss's name for BOSS."),
    text(card));
  }
}

const run = {
  "early-peers": earlyPeers, "early-tasks": earlyTasks, "opened-ahead": openedAhead,
  chase, "inbox-counts": inboxCounts, "cards-without-me": cardsWithoutMe,
}[process.argv[3]];
assert(run, `unknown case ${process.argv[3]}`);
Promise.resolve().then(run).then(
  () => console.log(`ok: ${process.argv[3]}`),
  (err) => {
    console.error(err);
    process.exitCode = 1;
  },
);
