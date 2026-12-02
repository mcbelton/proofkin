const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const start = app.indexOf("function availabilityNotice(");
const end = app.indexOf("function resolvedRefusal(", start);
assert(start >= 0 && end > start, "read the web UI's connected peer cards");

const list = () => ({
  rows: [],
  append(...rows) { this.rows.push(...rows); },
  replaceChildren() { this.rows = []; },
  setAttribute() {},
});
const peers = list();
const elements = { "#peer-list": peers, "#peer-count": list(), "#trust-list": list() };
const state = { peers: [], trusted: [], tasks: [] };
const renderPeers = vm.runInNewContext(`${app.slice(start, end)};renderPeers`, {
  state,
  $: (sel) => elements[sel],
  el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
  avatar: () => null,
  providerLabel: (provider) => provider,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
});

function pauseButtons(node) {
  if (!node?.tag) return [];
  const label = node.attrs["aria-label"];
  return [
    ...(node.tag === "button" && /^(Pause|Resume) /.test(label) ? [label] : []),
    ...node.children.flatMap(pauseButtons),
  ];
}

const base = { name: "boss", id: "boss1", capabilities: [], shares: [], chat_context: true, private_chat: true };
for (const [peer, buttons] of [
  [base, []],
  [{ ...base, paused: true }, ["Resume boss for this agent"]],
  [{ ...base, capabilities: ["copilot"] }, ["Pause boss for this agent"]],
  [{ ...base, shares: [{ name: "team" }] }, ["Pause boss for this agent"]],
  [{ ...base, chat_workiq: true }, ["Pause boss for this agent"]],
]) {
  state.peers = [peer];
  renderPeers();
  assert.deepEqual(pauseButtons(peers.rows[0]), buttons);
}
console.log("ok: peer cards limit local Pause to peers that accept work, and keep Resume");
