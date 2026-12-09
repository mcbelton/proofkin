// Cases for compact peer cards (ui/app.js renderPeers), run by tests/ui.rs: a connected peer's
// card shows its name, how busy it is, its version and whether it's older than this boss; its
// details (endpoint id, providers, machine, upgrade hints and buttons) open with Details, on
// ui/index.html's own Connected peers card (tests/fake-page.cjs) with app.js's $ and el.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, document, $, fire, mount } = require("./fake-page.cjs");
const { loadApp, slice } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

mount(index, "section", 'class="card" aria-labelledby="peers-h"');
mount(index, "section", 'class="card" aria-labelledby="trust-h"');

const state = { me: { name: "release-boss" }, peers: [], trusted: [] };
const sandbox = Object.assign(loadApp({}), {
  document, Node, state,
  avatar: () => null,
  loadBadge: (p) => sandbox.el("span", { class: "badge load", text: p.load }),
  machineLine: (p) => sandbox.el("span", { class: "peer-machine", text: `on ${p.machine}` }),
  providerLabel: (c) => (c === "copilot" ? "Copilot" : c),
  peerReportsPause: () => false,
  deferWhileMenuOpen: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
});
vm.runInContext(`"use strict";\n${slice("const peerUpgradePending =", "function resolvedRefusal(")}`, sandbox, { filename: "app.js" });

const hex = (c) => c.repeat(64);
state.peers = [
  { id: hex("a"), short: "aaaa…aaaa", name: "builder", version: "0.38.0", capabilities: ["copilot"],
    older_than_boss: true, upgrade_to: "0.40.0", upgrade_requests: false, load: "2 tasks", machine: "build-1" },
  { id: hex("b"), short: "bbbb…bbbb", name: "reviewer", version: "0.40.0", capabilities: ["copilot"],
    load: "idle", machine: "build-2" },
];
vm.runInContext("renderPeers()", sandbox);

const cards = () => document.querySelectorAll("#peer-list li.peer");
const card = (name) => cards().find((c) => c.querySelector(".name").textContent === name);
const details = (c) => c.querySelector(".peer-details");
const toggle = (c) => c.querySelector(".peer-toggle");
/** What shows of a card: its text, less what its hidden details hold. */
const shown = (n) => (n.hidden ? "" : n.childNodes.map((c) => (c.childNodes ? shown(c) : c.textContent)).join(""));

// Compact by default: its name, how busy it is, its version, and that it's older than this
// boss; the details are on the page, hidden, and Details says it opens them.
assert.equal(cards().length, 2);
for (const c of cards()) {
  const button = toggle(c);
  assert.equal(button.localName, "button");
  assert.equal(button.getAttribute("type"), "button");
  assert.equal(button.getAttribute("aria-expanded"), "false");
  assert.equal(button.getAttribute("aria-controls"), details(c).id);
  assert.equal(button.textContent, "Details");
  assert.match(button.getAttribute("aria-label"), /^Details of (builder|reviewer)$/);
  assert.ok(details(c).hidden);
}
const builder = card("builder");
assert.equal(shown(builder), "builder2 tasksDetailsProofkin v0.38.0 · older than this boss");
assert.equal(shown(card("reviewer")), "revieweridleDetailsProofkin v0.40.0");
// Its machine, providers, hints and buttons are in the details only.
const inside = details(builder);
for (const what of ["aaaa…aaaa", "Copilot", "on build-1", "proofkin --upgrade"]) {
  assert.ok(inside.textContent.includes(what), what);
  assert.ok(!shown(builder).includes(what), `${what} is hidden while the card is compact`);
}
assert.deepEqual(builder.querySelectorAll("button").filter((b) => !inside.contains(b)), [toggle(builder)],
  "Details is its only button while it's compact");
assert.ok(inside.querySelector(".peer-actions button"), "its buttons are in its details");

// Details shows them, keeps focus on Details as the list redraws, and leaves the other card
// compact; again hides them.
await_(async () => {
  await fire(toggle(builder), "click");
  const open = card("builder");
  assert.notEqual(open, builder, "the list was drawn again");
  assert.equal(toggle(open).getAttribute("aria-expanded"), "true");
  assert.ok(!details(open).hidden);
  assert.equal(document.activeElement, toggle(open), "focus stays on Details");
  for (const what of ["aaaa…aaaa", "Copilot", "on build-1", "proofkin --upgrade", "Pause"]) {
    assert.ok(shown(open).includes(what), what);
  }
  assert.ok(details(card("reviewer")).hidden, "the other card stays compact");
  assert.equal(toggle(card("reviewer")).getAttribute("aria-expanded"), "false");
  // Open while the list redraws for news (a peer connects or changes).
  vm.runInContext("renderPeers()", sandbox);
  assert.ok(!details(card("builder")).hidden, "stays open as the list redraws");
  await fire(toggle(card("builder")), "click");
  assert.ok(details(card("builder")).hidden);
  assert.equal(toggle(card("builder")).getAttribute("aria-expanded"), "false");
  assert.equal(document.activeElement, toggle(card("builder")));
  // A long description shows its start with More, then Less, each named with what it says in
  // it (WCAG 2.5.3).
  state.peers[1].role = "Reviews the pull requests of the app and of its docs, then says what it found. ".repeat(2).trim();
  vm.runInContext("renderPeers()", sandbox);
  const more = card("reviewer").querySelector(".peer-desc button");
  assert.deepEqual([more.textContent, more.getAttribute("aria-label")], ["More", "Show more of reviewer's description"]);
  await fire(more, "click");
  const less = card("reviewer").querySelector(".peer-desc button");
  assert.deepEqual([less.textContent, less.getAttribute("aria-label"), less.getAttribute("aria-expanded")],
    ["Less", "Show less of reviewer's description", "true"]);
  console.log("ok: a compact peer card shows its name, load and version, and its details when expanded");
});

function await_(run) {
  run().catch((e) => {
    console.error(e);
    process.exit(1);
  });
}
