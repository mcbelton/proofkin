const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const section = (start, end) => {
  const first = app.indexOf(`function ${start}(`);
  const last = app.indexOf(`function ${end}(`, first);
  assert(first >= 0 && last > first, start);
  return app.slice(first, last);
};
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
const { renderPeers, renderMe } = vm.runInNewContext(
  `${section("renderPeers", "resolvedRefusal")}${section("renderMe", "availabilityNotice")};({ renderPeers, renderMe })`,
  {
    $, state, document: {},
    el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
    avatar() {}, loadBadge() {}, machineLine() {}, peerAvailabilityMenu() {},
    deferWhileMenuOpen: () => false, renderMeAvatar() {}, providerLabel: (p) => p,
    hideResolvedRefusals() {}, renderTaskOptions() {}, syncEditorModels() {},
    peerUpgradeErrors: new Map(), savingPause: false, changeAgentPause() {},
    peerUpgradeWaitText: () => null,
  },
);
const text = (node) => typeof node === "string" ? node
  : [node.attrs?.text, ...(node.children ?? []).map(text)].filter(Boolean).join(" ");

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
// Set up, but this copy was started by hand: check the entry, not set it up again.
state.me.service_configured = true;
renderMe();
assert.match(text($("#facts")), /proofkin service status --profile boss/);
assert.doesNotMatch(text($("#facts")), /proofkin service install/);
state.me.service = true;
renderMe();
assert.match(text($("#facts")), /The sign-in service runs this agent/);
assert.doesNotMatch(text($("#facts")), /proofkin service install/);
console.log("ok: peer cards and Settings show the sign-in service");
