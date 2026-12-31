// When each peer is usually away, as the boss learned it from when the peer connected and went
// away (#1943), in the Peers pane and in its allowlist entry's Details (ui/app.js renderPeers),
// from each allowlisted peer's `usual_absences` (GET /api/state's `trusted`). A connected peer's
// card says it after its version, with on how many days and when the next one is in its tooltip;
// its allowlist entry says it with on how many of the days watched, online or not. A peer with none
// learned says nothing of it. tests/ui.rs runs this with node.
"use strict";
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
const { renderPeers, trustDetailsOpen } = vm.runInContext(`${menu};${cards};({ renderPeers, trustDetailsOpen })`, Object.assign(loadApp({}), {
  state,
  reconcileList: plainReconcile,
  $: (sel) => elements[sel],
  el: (tag, attrs, ...children) => ({ tag, attrs: attrs ?? {}, children: children.flat().filter(Boolean) }),
  avatar: () => null,
  icon: () => null,
  ICONS: {},
  ACCESS_SHORT: {},
  stamp: (ms) => `T${ms}`,
  providerLabel: (provider) => provider,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
}));

const text = (node) => typeof node === "string" ? node : (node.attrs.text ?? "") + node.children.map(text).join("");
/** The first node under `node` of class `cls`. */
const find = (node, cls) => {
  if (!node?.tag) return null;
  if (String(node.attrs.class ?? "").split(" ").includes(cls)) return node;
  for (const child of node.children) {
    const found = find(child, cls);
    if (found) return found;
  }
  return null;
};

const nightly = {
  text: "away 00:20–06:00 daily", start_minute: 20, end_minute: 360, days: 6, of: 7,
  next_start_ms: 1000, next_end_ms: 2000,
};
const lunch = { text: "away 12:00–13:00 daily", start_minute: 720, end_minute: 780, days: 4, of: 5, next_start_ms: null, next_end_ms: null };
const devbox = { id: "d1", name: "belton-devbox", capabilities: ["copilot"], shares: [], version: "0.60.0" };
const office = { id: "o1", name: "belton-devbox-office", capabilities: ["copilot"], shares: [], version: "0.60.0" };
state.peers = [devbox, office];
state.trusted = [
  { id: "d1", name: "belton-devbox", connected: true, usual_absences: [nightly] },
  { id: "o1", name: "belton-devbox-office", connected: true, usual_absences: [] },
  { id: "s1", name: "sleeper", connected: false, usual_absences: [nightly, lunch] },
];
for (const t of state.trusted) trustDetailsOpen().add(t.id);
renderPeers();

// The Peers pane: a connected peer's card says when it is usually away after its version; its
// tooltip says on how many days, when the next one is, and what the boss does with it.
const card = (name) => peers.rows.find((row) => text(row).includes(name));
const away = find(card("belton-devbox"), "peer-absences");
assert.equal(text(find(card("belton-devbox"), "peer-meta")), "Proofkin v0.60.0 · usually away 00:20–06:00 daily");
assert.equal(away.attrs.title, [
  "Learned from when it connected and went away. The boss doesn't start a long squad step on it just before.",
  "away 00:20–06:00 daily: on 6 of the last 7 days; next from T1000 to T2000",
].join("\n"));
// None learned: nothing said.
assert.equal(find(card("belton-devbox-office"), "peer-absences"), null);
assert.doesNotMatch(text(card("belton-devbox-office")), /away/);

// The allowlist: each entry's details, online or not, with on how many of the days watched.
const rows = (node) => (!node?.tag ? [] : node.attrs.class === "peer" ? [node] : node.children.flatMap(rows));
const entry = (name) => trust.rows.flatMap(rows).find((row) => text(find(row, "name")) === name);
assert.equal(text(find(entry("belton-devbox"), "trust-absences")), "Usually away 00:20–06:00 daily (6 of the last 7 days)");
const sleeper = find(entry("sleeper"), "trust-absences");
assert.equal(text(sleeper), "Usually away 00:20–06:00 daily, away 12:00–13:00 daily (6 of the last 7 days, 4 of the last 5 days)");
assert.match(sleeper.attrs.title, /away 12:00–13:00 daily: on 4 of the last 5 days$/, "no next one known: none said");
assert.equal(find(entry("belton-devbox-office"), "trust-absences"), null);

// An older boss's state, without usual_absences: nothing said, nothing broken.
state.trusted = state.trusted.map(({ usual_absences: _, ...t }) => t);
renderPeers();
assert.equal(find(card("belton-devbox"), "peer-absences"), null);
assert.equal(find(entry("sleeper"), "trust-absences"), null);
console.log("ok: the Peers pane and the allowlist say when each peer is usually away");
