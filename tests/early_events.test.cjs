// The page's live stream before its first state: through a Dev Tunnel a peers event can arrive
// before GET /api/state answers (state.me is still null). Runs ui/app.js's live updates and
// connected peer cards, with ui/menu.js, as tests/ui.rs loads them.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const menu = fs.readFileSync(path.join(path.dirname(process.argv[2]), "menu.js"), "utf8");
const section = (start, end) => {
  const from = app.indexOf(start);
  const to = app.indexOf(end, from);
  assert(from >= 0 && to > from, `read ${start} from the web UI`);
  return app.slice(from, to);
};
const peerCards = section("const peerUpgradePending =", "function resolvedRefusal(");
const liveUpdates = section("// ---------- live updates ----------", "// ---------- wiring ----------");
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

// A v0.50 peer behind this v0.51 boss: it takes upgrade requests but this boss may not ask.
const olderPeer = {
  id: "worker", short: "worker", name: "worker", capabilities: [], version: "0.50.0",
  older_than_boss: true, upgrade_to: version, upgrade_requests: true, can_upgrade: false,
};

async function earlyPeers() {
  const nodes = {
    "#peer-list": list(), "#peer-count": list(), "#trust-list": list(),
    "#update-banner": { hidden: true }, 'meta[name="proofkin-version"]': { content: version },
  };
  const state = { me: null, peers: [], trusted: [], ignored: [], feed: [], tasks: [] };
  const seen = { peerRenders: [], answer: null };
  let source;
  const noop = () => {};
  const context = {
    state, authLost: false, token: "test-session", chat: {},
    $: (sel) => nodes[sel],
    el: (tag, attrs, ...children) => ({
      tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
    }),
    EventSource: class {
      static CLOSED = 2;
      constructor() { source = this; }
    },
    api: (route) => {
      assert.equal(route, "/api/state");
      return new Promise((resolve) => { seen.answer = resolve; });
    },
    toast: (message) => assert.fail(message),
    seenRender: () => seen.peerRenders.push(state.me?.name ?? null),
    avatar: () => null, loadBadge: () => null, machineLine: () => null,
    peerReportsPause: () => false, hideResolvedRefusals: noop, renderTaskOptions: noop,
    syncEditorModels: noop, renderMe: noop, renderPlanDraftModels: noop, renderFeed: noop,
    renderTasks: noop, renderApprovals: noop, renderSquads: noop, renderWorkers: noop,
    redrawChats: noop, loadAudit: noop, loadRuns: noop, loadOps: noop, loadSchedules: noop,
    loadAutoResume: noop, loadDelegateSetting: noop, loadMergeSetting: noop,
    loadUpgradeSettings: noop, loadKeepAwake: noop, loadTools: noop, loadWorkers: noop,
    loadConnect: noop, loadFactory: noop, loadInvites: noop,
  };
  // Count each draw of the peer cards, with the boss's name the page had then.
  vm.runInNewContext(`${menu};${peerCards};${liveUpdates};
    const drawPeers = renderPeers;
    renderPeers = () => { seenRender(); drawPeers(); };
    connectEvents();`, context);

  // The tunnel opens the stream with its first events: GET /api/state is still on its way.
  source.onopen();
  assert.equal(typeof seen.answer, "function", "the page asks for its state when the stream opens");
  const peersEvent = { type: "peers", peers: [olderPeer], trusted: [], ignored: [], squads: [] };
  assert.doesNotThrow(() => source.onmessage({ data: JSON.stringify(peersEvent) }));
  assert.deepEqual(seen.peerRenders, [], "the peers wait for the page's state");
  assert.deepEqual(state.peers, []);

  // The state was read before the peer connected: the peers event that came first is newer.
  seen.answer({
    me: { name: "release-boss", version }, peers: [], trusted: [], squads: [], feed: [], tasks: [],
    ignored: [], approvals: [],
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(seen.peerRenders, ["release-boss", "release-boss"],
    "the state draws the cards, then the held peers event draws them again");
  assert.deepEqual(Array.from(state.peers, (p) => p.id), ["worker"]);
  const cards = nodes["#peer-list"].rows;
  assert.equal(cards.length, 1);
  assert.deepEqual(find(cards[0], "code"), ["proofkin peers upgrades release-boss on"]);
  assert(text(cards[0]).includes("Turn on “Let release-boss upgrade this agent” and save."),
    text(cards[0]));

  // Once the state has loaded, the stream's events apply at once.
  source.onmessage({ data: JSON.stringify({ ...peersEvent, peers: [] }) });
  assert.equal(seen.peerRenders.length, 3);
  assert.equal(state.peers.length, 0);
}

function cardsWithoutMe() {
  const nodes = { "#peer-list": list(), "#peer-count": list(), "#trust-list": list() };
  const state = { peers: [olderPeer], trusted: [] };
  const renderPeers = vm.runInNewContext(`${menu};${peerCards};renderPeers`, {
    state,
    $: (sel) => nodes[sel],
    el: (tag, attrs, ...children) => ({
      tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
    }),
    avatar: () => null, loadBadge: () => null, machineLine: () => null,
    peerReportsPause: () => false, hideResolvedRefusals() {}, renderTaskOptions() {},
    syncEditorModels() {},
  });
  for (const me of [undefined, null]) {
    state.me = me;
    assert.doesNotThrow(renderPeers);
    const [card] = nodes["#peer-list"].rows;
    assert.deepEqual(find(card, "code"), ["proofkin peers upgrades BOSS on"]);
    assert(text(card).includes("Turn on the setting that lets this boss upgrade the agent and save. " +
      "Or, on its machine, run proofkin peers upgrades BOSS on, with this boss's name for BOSS."),
    text(card));
  }
}

const run = { "early-peers": earlyPeers, "cards-without-me": cardsWithoutMe }[process.argv[3]];
assert(run, `unknown case ${process.argv[3]}`);
Promise.resolve().then(run).then(
  () => console.log(`ok: ${process.argv[3]}`),
  (err) => {
    console.error(err);
    process.exitCode = 1;
  },
);
