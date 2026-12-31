// The toolbar over the allowlist in Settings › Peers and allowlist (#4448), run by tests/ui.rs:
// the whole page (tests/whole-page.cjs) opens it on the 11 peers of
// tests/peers-section-fixture.cjs. A filter by name and chips with their counts say which peers
// show, and a sort in what order; a live redraw keeps them and the focus; and when nothing
// matches, the list says so and offers to clear them.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const {
  $, answer, context, document, load, navigate, pageErrors, settle, useVirtualClock, version, win,
} = require("./whole-page.cjs");
const { MACHINES, PEERS, state } = require("./peers-section-fixture.cjs");
const { testNow } = require("../e2e/perf/clock.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const idOf = (name) => PEERS.find((p) => p.name === name).id;
const row = (name) => $(`#trust-peer-${idOf(name)}`);
const list = () => $("#trust-list");
const names = () => list().querySelectorAll(".peer-head .name").map(words);
const groups = () => list().querySelectorAll(".trust-group-head h4").length;
const find = () => $("#trust-filter-find");
const sort = () => $("#trust-filter-sort");
const count = () => words($("#trust-filter-count"));
const chips = () => $("#trust-filter").querySelectorAll(".pane-filter-chip");
const chip = (label) => chips().find((b) => words(b).startsWith(`${label} (`));
const pressed = () => chips().filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => words(b).replace(/ \(.*/, ""));
/// The page's own state, which its scripts read.
const shown = () => vm.runInContext("state", context);
const peer = (name) => shown().trusted.find((t) => t.name === name);

function type(text) {
  find().value = text;
  find().dispatchEvent(new win.Event("input", { bubbles: true }));
}
function sortBy(value) {
  sort().value = value;
  sort().dispatchEvent(new win.Event("change", { bubbles: true }));
}
const clear = () => $("#trust-filter-clear").click();
/// Checks that the focus is on `node`: by identity, as a failed assert.equal prints the page.
function focused(node, why) {
  const on = document.activeElement;
  assert.ok(node && on === node, `the focus is on ${on?.localName}#${on?.id}: ${why}`);
}

const ALL = [
  "alice-devbox", "alice-devbox-ai", "alice-devbox-office", "alice-devbox-office2", "alice-laptop", "alice-laptop-wsl",
  "bob-laptop", "boss-eval", "build-office", "m365-reader", "ux-m365",
];
const OFFLINE = ["alice-laptop-wsl", "bob-laptop"];

function atFirst() {
  assert.ok(!$("#trust-filter-host").hidden, "it shows over 11 peers");
  assert.equal(count(), "11 peers · 9 online");
  assert.deepEqual(chips().map(words),
    ["All (11)", "Connected (9)", "Offline (2)", "Runs tasks here (1)", "Paused (1)", "Modified (1)"]);
  assert.deepEqual(pressed(), ["All"]);
  assert.equal(sort().value, "machine");
  assert.equal(groups(), 3);
  assert.equal(list().querySelectorAll(".trust-on").length, 0, "a machine's heading names it, not its rows");
  assert.equal(words($('label[for="trust-filter-find"]')), "Filter by name");
}

function eachChip() {
  for (const [label, expected] of [
    ["Connected", ALL.filter((n) => !OFFLINE.includes(n))],
    ["Offline", OFFLINE],
    ["Runs tasks here", ["alice-devbox-office2"]],
    ["Paused", ["build-office"]],
    ["Modified", ["alice-devbox-office2"]],
  ]) {
    chip(label).click();
    assert.deepEqual(pressed(), [label]);
    assert.deepEqual(names().sort(), [...expected].sort(), label);
    assert.equal(chip(label).textContent, `${label} (${expected.length})`, "its count is what it shows");
    const online = expected.filter((n) => !OFFLINE.includes(n)).length;
    assert.equal(count(), `${expected.length} of 11 peers · ${online} online`);
    chip("All").click();
    assert.deepEqual(pressed(), ["All"]);
    assert.equal(names().length, 11, "All shows them all again");
  }
  // A peer held until it proves its account is paused too.
  peer("bob-laptop").hold = { since_ms: 1, reason: "a new key" };
  win.drawTrustList();
  chip("Paused").click();
  assert.deepEqual(names().sort(), ["bob-laptop", "build-office"]);
  peer("bob-laptop").hold = null;
  clear();
}

function filterAndChips() {
  type("  LAPTOP ");
  assert.deepEqual(names(), ["alice-laptop", "alice-laptop-wsl", "bob-laptop"], "in any case, spaces around it aside");
  assert.equal(count(), "3 of 11 peers · 1 online");
  // The chips count what they would show with the name typed.
  assert.deepEqual(chips().map(words),
    ["All (3)", "Connected (1)", "Offline (2)", "Runs tasks here (0)", "Paused (0)", "Modified (0)"]);
  chip("Offline").click();
  assert.deepEqual(names(), OFFLINE);
  assert.equal(count(), "2 of 11 peers · 0 online");
  type("alice");
  assert.deepEqual(names(), ["alice-laptop-wsl"], "both the name and the chip must match");
  chip("All").click();
  assert.equal(find().value, "alice", "All keeps the name typed");
  assert.equal(names().length, 6);
  clear();
  assert.deepEqual([find().value, pressed(), names().length], ["", ["All"], 11]);
}

function sorts() {
  sortBy("name");
  assert.deepEqual(names(), ALL);
  assert.equal(groups(), 0, "one list");
  const on = (name) => words(row(name).querySelector(".trust-on"));
  assert.deepEqual([on("alice-devbox"), on("build-office")], ["This machine", `Machine ${MACHINES.office.slice(0, 8)}`]);

  // Those connected first, then the one seen last, then the one never seen; alike ones by name.
  const seen = OFFLINE.map((n) => peer(n).last_connected_ms);
  const online = ALL.filter((n) => !OFFLINE.includes(n));
  sortBy("seen");
  for (const [wsl, bob, last] of [
    [1000, 2000, ["bob-laptop", "alice-laptop-wsl"]],
    [2000, 1000, OFFLINE],
    [null, 1000, ["bob-laptop", "alice-laptop-wsl"]],
    [null, null, OFFLINE],
  ]) {
    peer(OFFLINE[0]).last_connected_ms = wsl;
    peer(OFFLINE[1]).last_connected_ms = bob;
    win.drawTrustList();
    assert.deepEqual(names(), [...online, ...last]);
  }
  OFFLINE.forEach((n, i) => { peer(n).last_connected_ms = seen[i]; });
  sortBy("machine");
  assert.equal(groups(), 3);
}

/// The polite status line says the toolbar's count, so a peer that connects or leaves is said
/// even when as many show, and also while nothing filters.
async function announced(clock) {
  const status = () => words($("#trust-filter-status"));
  const connect = async (on) => {
    peer("bob-laptop").connected = on;
    win.drawTrustList();
    await clock.advance(1000);
  };
  await clock.advance(1000);
  assert.equal(status(), "", "what the page first shows isn't said");
  await connect(true);
  assert.equal(status(), "11 peers · 10 online", "a live change is, with All on");
  type("bob");
  await clock.advance(1000);
  assert.equal(status(), "1 of 11 peers · 1 online");
  await connect(false);
  assert.equal(status(), "1 of 11 peers · 0 online", "as many show, but it left");
  $("#trust-filter-status").textContent = "";
  await connect(false);
  assert.equal(status(), "", "the same count isn't said again");
  type("nobody");
  await clock.advance(1000);
  assert.equal(status(), "None of 11 shown. Clear shows them all.");
  clear();
  await clock.advance(1000);
  assert.equal(status(), "11 peers · 9 online");
}

async function redraw(clock) {
  type("laptop");
  chip("Connected").click();
  sortBy("name");
  await clock.advance(1000);
  assert.equal(words($("#trust-filter-status")), "1 of 11 peers · 1 online, name", "the new count is announced");
  for (const control of [find(), chip("Connected"), sort()]) {
    control.focus();
    // bob-laptop connects, or leaves: a live update, which draws the list again.
    peer("bob-laptop").connected = !peer("bob-laptop").connected;
    const before = row("alice-laptop");
    win.drawTrustList();
    assert.ok(row("alice-laptop") !== before, "the list is drawn again");
    focused(control, "a redraw leaves it on the toolbar's control");
    assert.deepEqual([find().value, pressed(), sort().value], ["laptop", ["Connected"], "name"]);
    assert.deepEqual(names(), peer("bob-laptop").connected ? ["alice-laptop", "bob-laptop"] : ["alice-laptop"]);
  }
  await clock.advance(1000);
  assert.equal(words($("#trust-filter-status")), "2 of 11 peers · 2 online, name", "and so is a live change of it");
  peer("bob-laptop").connected = false;
  clear();

  // A row or a machine the filters hide once a peer changes: the focus goes to the filter, not
  // out of the list.
  for (const [control, why] of [
    [() => $(`#trust-more-${idOf("build-office")}`), "its row is hidden"],
    [() => row("build-office").closest(".trust-group").querySelector("h4"), "its machine is hidden"],
  ]) {
    chip("Paused").click();
    control().focus();
    focused(control(), "before");
    peer("build-office").paused = false;
    win.drawTrustList();
    assert.equal(names().length, 0);
    focused(find(), why);
    peer("build-office").paused = true;
    clear();
  }
}

function noMatch() {
  type("nobody");
  assert.equal(names().length, 0);
  assert.equal(words(list()), "No peer matches these filters. Clear filters");
  assert.equal(count(), "0 of 11 peers · 0 online");
  const button = $("#trust-filter-none");
  button.focus();
  win.drawTrustList();
  assert.ok($("#trust-filter-none") !== button, "the list is drawn again");
  focused($("#trust-filter-none"), "a redraw leaves it on Clear filters");
  $("#trust-filter-none").click();
  assert.deepEqual([find().value, names().length], ["", 11]);
  focused(find(), "the button that had it is gone");
}

async function linked() {
  type("laptop");
  navigate(`#settings/peers/${idOf("boss-eval")}`);
  await settle();
  assert.equal(find().value, "", "a link to a peer the filters hide clears them");
  focused(row("boss-eval"), "and goes to its row");
}

function fewPeers() {
  const { trusted } = shown();
  shown().trusted = trusted.slice(0, 3);
  win.drawTrustList();
  assert.ok($("#trust-filter-host").hidden, "none over a few peers");
  shown().trusted = trusted;
  win.drawTrustList();
  assert.ok(!$("#trust-filter-host").hidden);
}

(async () => {
  const clock = useVirtualClock(testNow());
  answer("GET /api/state", { ...state, me: { ...state.me, version } });
  answer("GET /api/invites", []);
  answer("GET /api/settings/history", { keep: 20, settings: [] });
  await load();
  navigate("#settings/peers");
  await settle();
  atFirst();
  await announced(clock);
  eachChip();
  filterAndChips();
  sorts();
  await redraw(clock);
  noMatch();
  await linked();
  fewPeers();
  assert.deepEqual(pageErrors, []);
  console.log("ok: the allowlist's toolbar filters, counts and sorts its peers, and a redraw keeps it");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
