const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

// The feed and its rows, with what a keyed list (reconcileList, #3184) moves them by.
function detach(node) {
  const parent = node.parent;
  if (!parent) return;
  const at = parent.children.indexOf(node);
  if (at >= 0) parent.children.splice(at, 1);
  node.parent = null;
}
function insert(parent, at, node) {
  detach(node);
  node.removed = false;
  node.parent = parent;
  parent.children.splice(at, 0, node);
}
const feed = {
  children: [],
  append(node) { insert(this, this.children.length, node); },
  prepend(node) { insert(this, 0, node); },
  get firstElementChild() { return this.children[0] ?? null; },
  contains(node) { return this.children.includes(node); },
  replaceChildren() { this.children = []; },
  querySelector() { return null; },
};
const el = (tag, attrs, ...children) => ({
  tag, attrs, children: children.filter(Boolean), dataset: { peer: attrs["data-peer"] },
  textContent: attrs.text ?? children.filter((child) => typeof child === "string").join(""),
  remove() {
    this.removed = true;
    if (this.parent === feed) detach(this);
  },
  after(node) { insert(this.parent, this.parent.children.indexOf(this) + 1, node); },
  get nextElementSibling() { return this.parent?.children[this.parent.children.indexOf(this) + 1] ?? null; },
  // What a busy button (markBusy, #2670) uses.
  attributes: new Map(),
  get childNodes() { return this.children; },
  hasAttribute(name) { return this.attributes.has(name); },
  getAttribute(name) { return this.attributes.get(name) ?? null; },
  setAttribute(name, value) { this.attributes.set(name, String(value)); },
  removeAttribute(name) { this.attributes.delete(name); },
  addEventListener() {},
  removeEventListener() {},
  replaceChildren(...nodes) {
    this.children = nodes;
    this.textContent = nodes.filter((child) => typeof child === "string").join("");
  },
});
const nodes = (node) => !node || typeof node === "string" || node.removed
  ? [] : [node, ...node.children.flatMap(nodes)];
const actions = () => nodes(feed).filter((node) => node.attrs?.class === "feed-peer-actions");
const refusal = (peer, text) => ({ kind: "system", level: "warn", peer, text });
const unrelated = { kind: "system", level: "warn", text: "A different warning" };
// The page's state has loaded (it has this agent), so the stream's peers events apply at once.
const state = {
  me: { name: "boss" }, ignored: [], trusted: [], feed: [
    refusal("cli", "Refused a connection from cli"),
    unrelated,
    refusal("cli", "Refused 4 connections from cli"),
    refusal("web", "Refused a connection from web"),
    refusal("teammate", "Refused a connection from teammate"),
  ],
};
const LIVE_PARTS = ["#live-pause", "#feed-live", "#tasks-live", "#runs-live", "#task-list", "#runs-list", "#live-banner"];
let events;
const page = Object.assign(loadApp({}), {
  state, authLost: false, token: "test", el, stamp: () => "now",
  localStorage: { getItem: () => null, setItem() {} },
  // The live parts' pause, stamps and banner (#2619, renderLive) aren't on this page.
  $: (sel) => {
    if (LIVE_PARTS.includes(sel)) return null;
    assert.equal(sel, "#feed");
    return feed;
  },
  document: { querySelectorAll: actions },
  getStartedNode: () => null,
  api: async (route, options) => {
    assert.equal(route, "/api/trust/web/ignore");
    assert.equal(options.method, "POST");
  },
  renderPeers: () => page.hideResolvedRefusals(), renderSquads() {}, renderWorkers() {}, redrawChats() {},
  renderProjects() {}, renderPlansDialog() {},
  EventSource: class { constructor() { events = this; } addEventListener() {} close() {} },
  setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
});
vm.runInContext([
  slice("function resolvedRefusal(", "// ---------- chat conversations ----------"),
  // What the stream's events compare their seq with (#3182).
  slice("let stateRequest = 0;", "/** Reads the page's state"),
  slice("let events = null;", "// ---------- wiring ----------"),
].join(";"), page);

async function check() {
  // A notice's row: its words (then any buttons), and its time.
  const texts = () => feed.children.map((row) => row.children[0].children[0].textContent);
  const buttons = (peer) => actions().filter(({ dataset }) => dataset.peer === peer)
    .flatMap(({ children }) => children.filter(({ tag }) => tag === "button"));
  let seq = 0;
  const update = (msg) => events.onmessage({ data: JSON.stringify({ ...msg, seq: ++seq }) });
  // A peers event, then the frame that draws the cards (#3184).
  const peers = (ignored, trusted) => {
    update({ type: "peers", peers: [], squads: [], ignored, trusted });
    page.flushRedraws();
  };
  page.renderFeed();
  page.connectEvents();
  page.releaseHeldEvents(seq);

  const teammate = [{ id: "teammate" }];
  assert.deepEqual(buttons("teammate").map(({ textContent }) => textContent), ["Allowlist…", "Ignore"]);
  const before = texts();
  peers([], teammate);
  assert.deepEqual(texts(), before, "allowlisting keeps every row");
  assert.equal(buttons("teammate").length, 0);

  peers(["cli"], teammate);
  assert.deepEqual(texts(), [unrelated.text, "Refused a connection from web", "Refused a connection from teammate"]);
  update({ type: "feed", item: refusal("cli", "Refused a connection from cli") });
  const ignore = buttons("web").find(({ textContent }) => textContent === "Ignore");
  await ignore.attrs.onclick();
  assert.deepEqual(texts(), [unrelated.text, "Refused a connection from teammate"]);
  assert.equal(buttons("teammate").length, 0);
  page.renderFeed();
  assert.deepEqual(texts(), [unrelated.text, "Refused a connection from teammate"], "ignored rows also left page state");
  console.log("ok: ignored refusals leave the feed; allowlisted refusals keep their text");
}

check().catch((error) => { console.error(error); process.exitCode = 1; });
