const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(path.join(path.dirname(__dirname), "ui", "app.js"), "utf8");
const section = (start, end) => app.slice(app.indexOf(start), app.indexOf(end));
const feed = {
  children: [],
  append(node) { this.children.push(node); },
  replaceChildren() { this.children = []; },
  querySelector() { return null; },
};
const el = (tag, attrs, ...children) => ({
  tag, attrs, children: children.filter(Boolean), dataset: { peer: attrs["data-peer"] },
  textContent: attrs.text ?? children.filter((child) => typeof child === "string").join(""),
  remove() { this.removed = true; },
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
let events;
const page = {
  state, authLost: false, token: "test", el, stamp: () => "now",
  localStorage: { getItem: () => null, setItem() {} },
  $: (sel) => { assert.equal(sel, "#feed"); return feed; },
  document: { querySelectorAll: actions },
  getStartedNode: () => null,
  api: async (route, options) => {
    assert.equal(route, "/api/trust/web/ignore");
    assert.equal(options.method, "POST");
  },
  renderPeers: () => page.hideResolvedRefusals(), renderSquads() {}, renderWorkers() {}, redrawChats() {},
  EventSource: class { constructor() { events = this; } addEventListener() {} close() {} },
  setTimeout: () => 0, clearTimeout() {}, setInterval: () => 0, clearInterval() {},
};
vm.runInNewContext([
  section("function resolvedRefusal(", "// ---------- chat conversations ----------"),
  section("let events = null;", "// ---------- wiring ----------"),
].join(";"), page);

async function check() {
  // A notice's row: its words (then any buttons), and its time.
  const texts = () => feed.children.map((row) => row.children[0].children[0].textContent);
  const buttons = (peer) => actions().filter(({ dataset }) => dataset.peer === peer)
    .flatMap(({ children }) => children.filter(({ tag }) => tag === "button"));
  let seq = 0;
  const update = (msg) => events.onmessage({ data: JSON.stringify({ ...msg, seq: ++seq }) });
  const peers = (ignored, trusted) => update({ type: "peers", peers: [], squads: [], ignored, trusted });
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
