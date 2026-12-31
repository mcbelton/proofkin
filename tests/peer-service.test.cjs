const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, plainReconcile, slice } = require("./app-loader.cjs");

const element = () => ({
  children: [], dataset: {},
  append(...children) { this.children.push(...children); },
  replaceChildren() { this.children = []; },
  setAttribute() {},
  querySelector() { return element(); },
});
const selectors = new Map();
const $ = (name) => {
  if (!selectors.has(name)) selectors.set(name, element());
  return selectors.get(name);
};
const state = {
  peers: [{ name: "worker", id: "key", short: "id", capabilities: [], availability: { service: true, standby: true } }],
  trusted: [],
  me: { profile: "boss", name: "boss", providers: [] },
};
const { renderPeers, renderMe } = vm.runInContext(
  `${slice("function renderPeers(", "function resolvedRefusal(")}${slice("function renderMe(", "function availabilityNotice(")};({ renderPeers, renderMe })`,
  Object.assign(loadApp({}), {
    $, state, document: {},
    el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
    avatar() {}, loadBadge() {}, machineLine() {}, peerAvailabilityMenu() {},
    deferWhileMenuOpen: () => false, renderMeAvatar() {}, providerLabel: (p) => p,
    hideResolvedRefusals() {}, renderTaskOptions() {}, syncEditorModels() {},
    peerUpgradeErrors: new Map(), savingPause: false, changeAgentPause() {},
    peerUpgradePending: new Set(), peerPausePending: new Set(), peerDescriptionsOpen: new Set(),
    availabilityPending: new Set(), availabilityErrors: new Map(), reconcileList: plainReconcile,
    peerUpgradeWaitText: () => null,
  }),
);
const text = (node) => (typeof node === "string" ? node
  : [node.attrs?.text, ...(node.children ?? []).map(text)].filter(Boolean).join(" ")).replace(/\s+/g, " ");
/** The words a node keeps whole on one line: its .whole-word spans' texts. */
const whole = (node) => (typeof node === "string" ? []
  : [...(node.attrs?.class === "whole-word" ? [node.attrs.text] : []), ...(node.children ?? []).flatMap(whole)]);

renderPeers();
const row = $("#peer-list").children[0];
const who = row.children.find((child) => child.attrs?.class === "who");
// On the card's meta line, with its version and endpoint id.
assert.match(text(who.children.find((child) => child.attrs?.class === "peer-meta")), /restarts on its own/);
delete state.peers[0].availability.service;
renderPeers();
assert.doesNotMatch(text($("#peer-list")), /restarts on its own/);

renderMe();
assert.match(text($("#facts")), /proofkin service install --profile boss -- --ui/);
// Each word of the command with a hyphen, the profile's name too, is whole on one line (#1676).
assert.deepEqual(whole($("#facts")), ["--profile", "--ui"]);
state.me.profile = "work-laptop";
renderMe();
assert.deepEqual(whole($("#facts")), ["--profile", "work-laptop", "--ui"]);
state.me.profile = "boss";
// Set up, but this copy was started by hand: check the entry, not set it up again.
state.me.service_configured = true;
renderMe();
assert.match(text($("#facts")), /proofkin service status --profile boss/);
assert.deepEqual(whole($("#facts")), ["--profile"]);
assert.doesNotMatch(text($("#facts")), /proofkin service install/);
state.me.service = true;
renderMe();
assert.match(text($("#facts")), /The sign-in service runs this agent/);
assert.doesNotMatch(text($("#facts")), /proofkin service install/);

// A restart its owner asked for waits for the agent to be idle (#1800): the banner under the top
// bar and Settings › This agent say to what release and what it waits for, in the agent's words.
assert.equal($("#restart-banner").hidden, true, "no restart waits");
state.me.restart = { version: "9.9.9", waits_for: ["1 chat question"], text: "Will restart to v9.9.9 when idle; waiting for 1 chat question" };
renderMe();
assert.equal($("#restart-banner").hidden, false);
assert.equal($("#restart-message").textContent, "Will restart to v9.9.9 when idle; waiting for 1 chat question");
assert.match(text($("#facts")), /Restart Will restart to v9\.9\.9 when idle; waiting for 1 chat question/);
// As what it waits for changes, so do they.
state.me.restart = { version: "9.9.9", waits_for: [], text: "Will restart to v9.9.9 in a moment" };
renderMe();
assert.equal($("#restart-message").textContent, "Will restart to v9.9.9 in a moment");
// Back from the restart, its status has none: both go.
delete state.me.restart;
renderMe();
assert.equal($("#restart-banner").hidden, true);
assert.equal($("#restart-message").textContent, "");
assert.doesNotMatch(text($("#facts")), /Restart/);
console.log("ok: peer cards and Settings show the sign-in service, and a restart that waits");
