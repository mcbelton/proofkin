// Render the connected peer cards from ui/app.js as tests/ui.rs loads them.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, plainReconcile, slice } = require("./app-loader.cjs");

const menu = fs.readFileSync(path.join(__dirname, "..", "ui", "menu.js"), "utf8");
const cards = slice("const peerUpgradePending =", "function resolvedRefusal(");

const list = () => ({
  rows: [],
  append(...rows) { this.rows.push(...rows); },
  replaceChildren() { this.rows = []; },
  setAttribute() {},
});
const peers = list();
const elements = { "#peer-list": peers, "#peer-count": list(), "#trust-list": list() };
const state = { me: { name: "release-boss" }, peers: [], trusted: [] };
const renderPeers = vm.runInContext(`${menu};${cards};renderPeers`, Object.assign(loadApp({}), {
  state,
  reconcileList: plainReconcile,
  $: (sel) => elements[sel],
  el: (tag, attrs, ...children) => ({
    tag, attrs, children: children.flat().filter((c) => c != null && c !== false),
  }),
  avatar: () => null,
  loadBadge: () => null,
  machineLine: () => null,
  peerReportsPause: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
}));

const text = (n) => typeof n === "string" ? n : (n.attrs.text ?? "") + n.children.map(text).join("");
const find = (n, tag) => typeof n === "string" ? [] :
  [...(n.tag === tag ? [text(n)] : []), ...n.children.flatMap((c) => find(c, tag))];
// The upgrade commands on a card, less the control hint's (tests/peer-control-hint.test.cjs).
const upgradeCommands = (card) => find(card, "code").filter((c) => c.includes("upgrade"));

const peer = { id: "worker", name: "worker", capabilities: [], older_than_boss: true, upgrade_to: "0.40.0" };
const cases = [
  [{ version: "0.38.0", upgrade_requests: false, can_upgrade: false },
    "Run proofkin --upgrade on this peer, then restart its agent.", "proofkin --upgrade", []],
  // A permission bit can't make an older release support the request.
  [{ version: "0.38.0", upgrade_requests: false, can_upgrade: true },
    "Run proofkin --upgrade on this peer, then restart its agent.", "proofkin --upgrade", []],
  [{ version: "0.39.0", upgrade_requests: true, can_upgrade: false },
    "If its web UI has the setting, open Allowlist → Change… for this boss. " +
    "Turn on “Let release-boss upgrade this agent” and save. " +
    "Or, on its machine, run proofkin peers upgrades release-boss on.",
    "proofkin peers upgrades release-boss on", []],
  [{ version: "0.39.0", upgrade_requests: true, can_upgrade: true },
    null, null, ["Upgrade to v0.40.0"]],
  [{ version: "0.39.0", upgrade_requests: true, can_upgrade: true, can_control: true,
    availability: { standby: true } },
    null, null, []],
  [{ version: "0.40.0", older_than_boss: false, upgrade_requests: true, can_upgrade: true },
    null, null, []],
];
for (const [fields, hint, command, buttons] of cases) {
  state.peers = [{ ...peer, short: "id", ...fields }];
  renderPeers();
  const [card] = peers.rows;
  assert.deepEqual(find(card, "button").filter((label) => label.startsWith("Upgrade")), buttons);
  assert.deepEqual(upgradeCommands(card), command ? [command] : []);
  if (hint) assert(text(card).includes(hint), text(card));
}

console.log("ok: peer cards offer upgrades only when the older peer supports and allows them");
