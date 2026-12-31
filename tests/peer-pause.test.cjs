const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, plainReconcile, slice } = require("./app-loader.cjs");

const menu = fs.readFileSync(path.join(__dirname, "..", "ui", "menu.js"), "utf8");
const cards = slice("function availabilityNotice(", "function resolvedRefusal(");

const list = () => ({
  rows: [],
  append(...rows) { this.rows.push(...rows); },
  replaceChildren() { this.rows = []; },
  setAttribute() {},
});
const peers = list();
const trust = list();
const elements = { "#peer-list": peers, "#peer-count": list(), "#trust-list": trust };
const state = { peers: [], trusted: [], tasks: [] };
const { renderPeers, peerPausePending, trustMoreItems } = vm.runInContext(`${menu};${cards};({ renderPeers, peerPausePending, trustMoreItems })`, Object.assign(loadApp({}), {
  state,
  reconcileList: plainReconcile,
  $: (sel) => elements[sel],
  el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
  avatar: () => null,
  icon: () => null,
  ICONS: {},
  ACCESS_SHORT: { "workspace-write": "Edit files" },
  providerLabel: (provider) => provider,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
}));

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
// While its pause saves, the button says so and is named as it says, not with its action.
state.peers = [{ ...base, capabilities: ["copilot"] }];
peerPausePending.add("boss1");
renderPeers();
const buttonsOf = (node) => (node?.tag ? [...(node.tag === "button" ? [node] : []), ...node.children.flatMap(buttonsOf)] : []);
const saving = buttonsOf(peers.rows[0]).find((b) => b.children.includes("Saving…"));
assert.deepEqual([saving.attrs["aria-disabled"], Boolean(saving.attrs.disabled), saving.attrs["aria-label"]], ["true", false, null]);
peerPausePending.delete("boss1");

// The allowlist: a peer that may run tasks here says so, with its access, limit and folders;
// another says it only chats. Each row's More… pauses or resumes it, online or not.
const rows = (node) => (!node?.tag ? [] : node.attrs.class === "peer" ? [node] : node.children.flatMap(rows));
const text = (node) => typeof node === "string" ? node : (node.attrs.text ?? "") + node.children.map(text).join("");
state.peers = [];
state.trusted = [
  { id: "t1", name: "teammate", connected: true, can_delegate: true, access: "workspace-write", tasks_per_hour: 6, shares: ["app"] },
  { id: "t2", name: "devbox", connected: false, can_delegate: false },
];
renderPeers();
const [teammate, devbox] = trust.rows.flatMap(rows).map(text);
assert.match(teammate, /^teammateyour peerConnected · Runs tasks: Edit files · 6\/h · app/);
assert.match(devbox, /^devboxyour peerOffline · Chat only/);
assert.doesNotMatch(devbox, /tasks/);
const pauses = (t) => [...trustMoreItems(t, "more")].filter((i) => /^(Pause|Resume)$/.test(i.text)).map((i) => i.name);
assert.deepEqual(pauses(state.trusted[1]), ["Pause devbox for this agent"]);
assert.deepEqual(pauses({ ...state.trusted[0], paused: true }), ["Resume teammate for this agent"]);
console.log("ok: peer cards limit local Pause to peers that accept work, and keep Resume; the allowlist says who runs tasks here");
