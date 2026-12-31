// Cases for why a peer card has no Availability or Machine limits… (#1216), run by tests/ui.rs:
// a peer that doesn't let this boss control it says so under its actions, with the command on
// the peer that allows it, beside the boss's own Pause, whose title says what it does; a peer
// with control shows both and no hint; a partial grant names what it doesn't cover. On
// ui/index.html's own Connected peers card (tests/fake-page.cjs) with app.js's $ and el.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, document, mount } = require("./fake-page.cjs");
const { loadApp, slice } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const menu = fs.readFileSync(path.join(ui, "menu.js"), "utf8");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
const menuButton = /^function menuButton\([\s\S]*?\r?\n\}\r?\n/m.exec(menu);
assert.ok(menuButton, "menu.js defines menuButton");
// It builds its items with menuItemButton.
const menuItemButton = /^function menuItemButton\([\s\S]*?\r?\n\}\r?\n/m.exec(menu);
assert.ok(menuItemButton, "menu.js defines menuItemButton");

mount(index, "section", 'class="card" aria-labelledby="peers-h"');
mount(index, "section", 'class="card" aria-labelledby="trust-h"');

const state = { me: { name: "release-boss" }, peers: [], trusted: [] };
const sandbox = Object.assign(loadApp({}), {
  document, Node, state,
  avatar: () => null,
  loadBadge: () => null,
  machineLine: () => null,
  providerLabel: (c) => c,
  peerReportsPause: () => false,
  deferWhileMenuOpen: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
});
vm.runInContext(["\"use strict\";", menuButton[0], menuItemButton[0],
  slice("const peerUpgradePending =", "function resolvedRefusal(")].join("\n"), sandbox, { filename: "app.js" });

const hex = (c) => c.repeat(64);
const peer = (id, name, fields) => ({
  id: hex(id), short: `${id}…${id}`, name, version: "0.55.0", capabilities: ["copilot"], ...fields,
});
const both = { availability: true, limits: true };
state.peers = [
  peer("a", "belton-devbox2", { can_control: false, control_scope: both }),
  peer("b", "belton-devbox", { can_control: true, control_scope: both }),
  peer("c", "office2", { can_control: true, control_scope: { availability: false, limits: true } }),
  peer("d", "laptop", { can_control: true, control_scope: { availability: true, limits: false } }),
];
vm.runInContext("renderPeers()", sandbox);

const card = (name) => document.querySelectorAll("#peer-list li.peer")
  .find((c) => c.querySelector(".name").textContent === name);
const actions = (c) => c.querySelector(".peer-actions");
/** Its actions, by what they say to a screen reader (a menu's items say nothing). */
const labels = (c) => actions(c).querySelectorAll("button")
  .map((b) => b.getAttribute("aria-label")).filter(Boolean);
const hints = (c) => c.querySelectorAll(".peer-control-hint");
/** The hint of a card, which is under its actions, in its details. */
const hint = (c) => {
  assert.equal(hints(c).length, 1);
  const [found] = hints(c);
  assert.ok(c.querySelector(".peer-details").contains(found), "in its details");
  assert.equal(found.previousElementSibling, actions(c), "under its actions");
  return found;
};
const codes = (n) => n.querySelectorAll("code").map((c) => c.textContent);
const command = "proofkin peers control release-boss on --profile <its profile>";

// No control: the boss's own Pause, which says it only stops this boss's new work, and why
// Availability and Machine limits… are missing, with the command that allows them.
const none = card("belton-devbox2");
assert.deepEqual(labels(none), ["Pause belton-devbox2 for this agent", "Rename belton-devbox2"]);
const pause = actions(none).querySelector("button");
assert.equal(pause.textContent, "Pause");
assert.equal(pause.getAttribute("title"),
  "Only stops this boss from sending it new work. The peer isn't told, and its own availability doesn't change.");
assert.equal(hint(none).textContent, "belton-devbox2 doesn't let this boss set its availability or its limits. " +
  `To allow it, run ${command} on it (add --limits or --availability for only one).`);
assert.deepEqual(codes(hint(none)), [command, "--limits", "--availability"]);
assert.ok(hint(none).className.split(" ").includes("peer-about"), "the card's hint style");

// Control: Availability and Machine limits…, and no hint.
const controlled = card("belton-devbox");
assert.deepEqual(labels(controlled), ["Availability for belton-devbox", "Machine limits for belton-devbox", "Rename belton-devbox"]);
assert.equal(actions(controlled).querySelector(".menu-btn").textContent, "Availability");
assert.equal(actions(controlled).querySelector("[aria-label='Machine limits for belton-devbox']").textContent,
  "Machine limits…");
assert.equal(hints(controlled).length, 0);

// Its limits only: Machine limits… and Pause; the hint names its availability.
const limitsOnly = card("office2");
assert.deepEqual(labels(limitsOnly), ["Pause office2 for this agent", "Machine limits for office2", "Rename office2"]);
assert.equal(hint(limitsOnly).textContent,
  `office2 doesn't let this boss set its availability, only its limits. To allow both, run ${command} on it.`);
assert.deepEqual(codes(hint(limitsOnly)), [command]);

// Its availability only: the menu, no Machine limits…; the hint names its limits.
const availabilityOnly = card("laptop");
assert.deepEqual(labels(availabilityOnly), ["Availability for laptop", "Rename laptop"]);
assert.equal(hint(availabilityOnly).textContent,
  `laptop doesn't let this boss set its limits, only its availability. To allow both, run ${command} on it.`);

// Before the page's state has this boss's name, the command says where it goes.
state.me = null;
vm.runInContext("renderPeers()", sandbox);
assert.deepEqual(codes(hint(card("belton-devbox2"))),
  ["proofkin peers control <this boss> on --profile <its profile>", "--limits", "--availability"]);
assert.equal(hints(card("belton-devbox")).length, 0);

console.log("ok: a peer card says why Availability or Machine limits… are missing, how to allow them, " +
  "and what Pause does");
