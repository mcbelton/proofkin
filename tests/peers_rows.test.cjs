// The allowlist in Settings › Peers and allowlist as compact rows grouped by machine (#4448), run
// by tests/ui.rs: the whole page (tests/whole-page.cjs) opens it on the 11 peers of
// tests/peers-section-fixture.cjs. Each machine is named once, over its peers; a row says who the
// peer is, its state and what it may do, and only what differs from its defaults, with Reset;
// Details are built once opened; and More… holds the rest of its actions, by their full names.
"use strict";
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { $, answer, context, document, load, navigate, pageErrors, requests, settle, version, win } = require("./whole-page.cjs");
const { MACHINES, PEERS, state } = require("./peers-section-fixture.cjs");

const words = (node) => node.textContent.replace(/\s+/g, " ").trim();
const list = () => $("#trust-list");
const groups = () => list().children;
const idOf = (name) => PEERS.find((p) => p.name === name).id;
const row = (name) => $(`#trust-peer-${idOf(name)}`);
const more = (name) => $(`#trust-more-${idOf(name)}`);
const menuOf = (name) => $(`#trust-more-${idOf(name)}-menu`);
const items = (name) => menuOf(name).querySelectorAll("[role=menuitem]");
/// What a screen reader reads of a menu item: its text but for what is hidden from it.
const spoken = (item) => item.querySelector(".menu-text").children
  .filter((part) => part.getAttribute("aria-hidden") !== "true").map(words);
const names = (group) => group.querySelectorAll(".peer-head .name").map(words);
const sent = () => requests.filter((r) => r.method !== "GET");
const draw = () => win.drawTrustList();
/// The page's own state, which its scripts read.
const shown = () => vm.runInContext("state", context);
/// Clicks `node`, or presses a key on it, and lets what that started settle.
async function fire(node, type, init = {}) {
  if (type === "click") node.click();
  else node.dispatchEvent(new win.KeyboardEvent(type, { bubbles: true, cancelable: true, ...init }));
  await settle();
}

const named = (node) => (node ? `${node.localName}#${node.id} ${node.getAttribute("aria-label") ?? ""}` : "nothing");
/// Checks that the focus is on `node`: by identity, as a failed assert.equal prints the page.
function focused(node, why = "") {
  const on = document.activeElement;
  assert.ok(node && on === node, `the focus is on ${named(on)}, not ${named(node)}: ${why}`);
}

/// Opens a peer's More… and gives its item of accessible name `name`.
function openMore(peer, name) {
  more(peer).focus();
  menuOf(peer).showPopover();
  const item = items(peer).find((i) => spoken(i)[0] === name);
  assert.ok(item, `${name}: ${items(peer).map((i) => spoken(i)[0]).join(", ")}`);
  return item;
}
async function choose(peer, name) {
  await fire(openMore(peer, name), "click");
}
/// Closes a dialog with its button `cancel`. As in a browser, the focus is lost with it: what
/// opened it was drawn again meanwhile.
async function dismiss(cancel) {
  document.activeElement.blur();
  await fire($(cancel), "click");
}

function grouped() {
  const short = (machine) => MACHINES[machine].slice(0, 8);
  assert.deepEqual(groups().map((g) => words(g.querySelector(".trust-group-head"))), [
    `This machine · ${short("desk")}5 peers · 5 online`,
    `Machine ${short("office")}3 peers · 3 online`,
    `Machine ${short("laptop")}3 peers · 1 online`,
  ]);
  // Digital workers, then your peers, then another person's; an offline one with its machine.
  assert.deepEqual(groups().map(names), [
    ["boss-eval", "m365-reader", "ux-m365", "alice-devbox", "alice-devbox-ai"],
    ["alice-devbox-office", "alice-devbox-office2", "build-office"],
    ["alice-laptop", "alice-laptop-wsl", "bob-laptop"],
  ]);
  for (const g of groups()) {
    const heading = g.querySelector("h4");
    assert.equal(g.querySelector("ul").getAttribute("aria-labelledby"), heading.id, "its peers are named by its heading");
    assert.equal(g.querySelector(".trust-group-proposal").childNodes.length, 0, "the proposal's place is empty");
  }
  assert.doesNotMatch(words(list()), /same machine/i);
}

function rows() {
  const says = (name) => [words(row(name).querySelector(".peer-head")), words(row(name).querySelector(".trust-line"))];
  assert.deepEqual(says("boss-eval"), ["boss-evaldigital worker", "Connected · idle · Chat only"]);
  assert.deepEqual(says("alice-devbox"), ["alice-devboxyour peer", "Connected · idle · Chat only"]);
  assert.deepEqual(says("build-office"), ["build-officeyour peerpaused", "Connected · idle · Chat only"]);
  assert.deepEqual(says("alice-devbox-office2"),
    ["alice-devbox-office2your peer", "Connected · idle · Runs tasks: Edit files · 60/h · data, app"]);
  const since = win.stamp(Date.UTC(2026, 8, 1, 9));
  assert.deepEqual(says("bob-laptop"), ["bob-laptopanother person's", `Offline since ${since} · Chat only`]);

  // The defaults are said once, over the list, with where to choose others; a row repeats none.
  assert.equal(words($("#trust-note")),
    "New peers of yours get: chat only, Read only, data, 20 tasks an hour (60 once marked as your own), no upgrade, no control.");
  assert.equal(words($('[data-setting="allowlist"] .setting-about')).split("Change…").length, 2, "one intro");
  assert.doesNotMatch(words(list()), /default|20\/h|upgrade|control/i);
  assert.equal(list().querySelectorAll(".trust-details, .trust-origins, .settings-history, [role=menuitem]").length, 0,
    "details and menus are built only once opened");

  // Only the peer with grants of its own says so.
  assert.deepEqual(list().querySelectorAll(".trust-chip").map((c) => [c.closest("li.peer").id, words(c)]), [
    "60/h", "Edit files", "folders data, app",
  ].map((v) => [`trust-peer-${idOf("alice-devbox-office2")}`, `Modified: ${v}Reset`]));
}

/// The states and grants the fixture doesn't have.
function otherRows() {
  const { trusted, peers } = shown();
  const line = (change, peer = null) => {
    shown().trusted = [{ ...trusted[0], ...change }];
    shown().peers = peer ? [{ ...peers[0], ...peer }] : [];
    draw();
    return [words(groups()[0].querySelector("h4")), words(list().querySelector(".trust-line"))];
  };
  const desk = `This machine · ${MACHINES.desk.slice(0, 8)}`;
  assert.deepEqual(line({ connected: false, machine_id: null, last_connected_ms: null }), ["Machine not known", "Never seen · Chat only"]);
  assert.match(line({}, { load: { running: 1, queued: 0, slots: 4 } })[1], /^Connected · (?!idle).*running.* · Chat only$/);
  assert.deepEqual(line({
    can_delegate: true, shares: ["data", "app", "docs"], m365: { labels: ["General"], tools: false }, hold: { since_ms: 1, reason: "a new key" },
  }), [desk, "Connected · Runs tasks: Read only · 20/h · 3 folders · M365"]);
  assert.ok(list().querySelectorAll(".badge").some((b) => words(b) === "held"));

  // The list draws the peers it is given: what a filter or a sort leaves, in its order.
  Object.assign(shown(), { trusted, peers });
  const two = win.trustGroups([trusted[7], trusted[5], trusted[0]]);
  assert.deepEqual([...two].map((g) => [g.mine, g.online, [...g.peers].map((t) => t.name)]),
    [[true, 1, ["alice-devbox"]], [false, 2, ["build-office", "alice-devbox-office"]]]);
  draw();
}

async function details() {
  const name = "alice-devbox-office2";
  const toggle = () => $(`#trust-details-toggle-${idOf(name)}`);
  assert.deepEqual([toggle().getAttribute("aria-expanded"), toggle().hasAttribute("aria-controls")], ["false", false]);
  toggle().focus();
  await fire(toggle(), "click");
  focused(toggle(), "the focus stays on Details");
  assert.equal(toggle().getAttribute("aria-expanded"), "true");
  const open = $(`#${toggle().getAttribute("aria-controls")}`);
  assert.ok(open.closest("li.peer") === row(name), "under its row");
  assert.equal(open.querySelectorAll("[data-grant]").length, 5, "each grant with where it comes from");
  assert.match(words(open), /Used of your accounts today: 3 tasks .*Caps: none/);
  assert.match(words(open), /Typical check times: in app: clippy 52 s/);
  assert.ok(open.querySelector("[data-history]"), "and its history");
  // Drawn again, it stays open and keeps the focus; the others stay closed.
  const reset = () => $(`#trust-details-${idOf(name)}`).querySelectorAll("[data-reset]")[0];
  reset().focus();
  const label = reset().getAttribute("aria-label");
  draw();
  assert.equal(list().querySelectorAll(".trust-details").length, 1);
  focused(reset());
  assert.equal(document.activeElement.getAttribute("aria-label"), label);
  await fire(toggle(), "click");
  assert.equal(list().querySelectorAll(".trust-details").length, 0);
}

async function resets() {
  const name = "alice-devbox-office2";
  const chip = (key) => row(name).querySelector(`[data-modified="${key}"]`);
  const button = chip("tasks_per_hour").querySelector("button");
  assert.equal(button.getAttribute("aria-label"), `Reset tasks an hour for ${name}`);
  const { origins } = shown().trusted.find((t) => t.name === name);
  answer(`POST /api/trust/${idOf(name)}/reset`, {
    name, origins: { ...origins, tasks_per_hour: { value: 20, fallback: 20, modified: false, source: "default", shown: "Default: 20" } },
  });
  const before = sent().length;
  button.focus();
  await fire(button, "click");
  await settle();
  assert.deepEqual(sent().slice(before).map((r) => [r.method, r.path, r.body]),
    [["POST", `/api/trust/${idOf(name)}/reset`, { setting: "tasks_per_hour" }]]);
  assert.ok(!chip("tasks_per_hour"), "its chip goes");
  assert.ok(chip("access") && chip("shares"), "the others stay");
  assert.match(words(row(name).querySelector(".trust-may")), / · 20\/h · /);
  focused(row(name), "the focus goes to its row");
}

/// A Reset that gives more asks first. A live update draws the list again meanwhile, and Cancel
/// gives the focus to the same Reset, or to the row once that is gone.
async function resetCancelled() {
  const name = "alice-devbox-office2";
  const entry = shown().trusted.find((t) => t.name === name);
  const { origins } = entry;
  const lowered = {
    ...origins,
    tasks_per_hour: { value: 5, fallback: 20, modified: true, source: "set", level: "peer", shown: "Set for this peer" },
  };
  const chip = () => $(`#trust-reset-${idOf(name)}-tasks_per_hour`);
  const inDetails = () => $(`#trust-origin-${idOf(name)}-tasks_per_hour`).querySelector("[data-reset]");
  const before = sent().length;
  const cancelled = async (reset, meanwhile) => {
    reset.focus();
    await fire(reset, "click");
    assert.ok($("#confirm-dialog").open, "more than you set: it asks");
    meanwhile?.();
    draw();
    assert.ok(!reset.isConnected, "drawn again under the question");
    $("#confirm-dialog").close("cancel");
    await settle();
  };
  entry.origins = lowered;
  draw();
  await cancelled(chip());
  focused(chip(), "its chip, drawn again");
  await cancelled(chip(), () => { entry.origins = origins; });
  focused(row(name), "its chip is gone");

  entry.origins = lowered;
  draw();
  await fire($(`#trust-details-toggle-${idOf(name)}`), "click");
  await cancelled(inDetails());
  focused(inDetails(), "the one in Details, not the chip");
  await fire($(`#trust-details-toggle-${idOf(name)}`), "click");
  assert.equal(sent().length, before, "Cancel sends nothing");
  entry.origins = origins;
  draw();
}

async function moreActions() {
  const peer = "alice-devbox-office2";
  const change = row(peer).querySelectorAll("button").find((b) => words(b) === "Change…");
  assert.equal(change.getAttribute("aria-label"), `Change what ${peer} may do`, "Change… stays on the row");
  assert.equal(more(peer).getAttribute("aria-label"), `More… ${peer}`);
  openMore(peer, `Rename ${peer}`);
  assert.deepEqual(items(peer).map((i) => [words(i.querySelector(".menu-text").firstElementChild), spoken(i)[0]]), [
    ["Rename…", `Rename ${peer}`],
    ["Caps…", `Usage caps for ${peer}`],
    ["Pause", `Pause ${peer} for this agent`],
    ["Machine limits…", `Machine limits for ${peer}`],
    ["History…", `History… of ${peer}'s allowlist entry`],
    ["Remove…", `Remove ${peer} from the allowlist`],
  ]);
  focused(items(peer)[0], "the keyboard starts on the first");
  // The list isn't drawn again under the open menu, but once it closes.
  const drawn = row(peer);
  draw();
  assert.ok(row(peer) === drawn, "not under the open menu");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(row(peer) !== drawn, "once it closes");
  focused(more(peer), "Escape goes back to More…");

  // Each opens its dialog, and closing it goes back to More….
  for (const [name, dialog, heading, cancel] of [
    [`Rename ${peer}`, "#peer-name-dialog", `Rename ${peer}`, "#peer-name-cancel"],
    [`Usage caps for ${peer}`, "#peer-caps-dialog", `Usage caps for ${peer}`, "#peer-caps-cancel"],
    [`History… of ${peer}'s allowlist entry`, "#settings-history-dialog", `History of ${peer}'s allowlist entry`, "#settings-history-close"],
  ]) {
    await choose(peer, name);
    assert.ok($(dialog).open, name);
    assert.ok(words($(dialog)).includes(heading), heading);
    draw();
    await dismiss(cancel);
    assert.ok(!$(dialog).open);
    focused(more(peer), `${name}: back to More…`);
  }

  // What doesn't apply is off and says why; it can be set once the peer allows it.
  const limits = `Machine limits for ${peer}`;
  const off = openMore(peer, limits);
  assert.deepEqual([off.getAttribute("aria-disabled"), spoken(off)[1]], ["true", "It doesn't let this agent set its limits"]);
  menuOf(peer).hidePopover();
  assert.equal(spoken(openMore("bob-laptop", "Machine limits for bob-laptop"))[1], "It's offline");
  const caps = items("bob-laptop").find((i) => spoken(i)[0] === "Usage caps for bob-laptop");
  assert.deepEqual([caps.getAttribute("aria-disabled"), spoken(caps)[1]], ["true", "It runs no tasks here: Change… lets it"]);
  menuOf("bob-laptop").hidePopover();
  shown().peers.find((p) => p.name === peer).can_control = true;
  draw();
  await choose(peer, limits);
  assert.ok($("#peer-limits-dialog").open);
  await dismiss("#peer-limits-cancel");
  focused(more(peer));

  // Pause and Resume.
  answer(`PUT /api/trust/${idOf(peer)}/pause`, { paused: true });
  let before = sent().length;
  await choose(peer, `Pause ${peer} for this agent`);
  assert.deepEqual(sent().slice(before).map((r) => [r.path, r.body]), [[`/api/trust/${idOf(peer)}/pause`, { paused: true }]]);
  assert.ok(row(peer).querySelectorAll(".badge").some((b) => words(b) === "paused"));
  focused(more(peer));
  openMore(peer, `Resume ${peer} for this agent`);
  menuOf(peer).hidePopover();

  // Remove… names the peer and asks first: Cancel sends nothing.
  before = sent().length;
  const remove = `Remove ${peer} from the allowlist`;
  await choose(peer, remove);
  const confirm = $("#confirm-dialog");
  assert.ok(confirm.open);
  assert.equal(words($("#confirm-h")), `${remove}?`);
  focused($("#confirm-cancel"));
  confirm.close("cancel");
  await settle();
  assert.equal(sent().length, before);
  focused(more(peer));
  answer(`DELETE /api/trust/${idOf(peer)}`, {});
  await choose(peer, remove);
  confirm.close("ok");
  await settle();
  assert.deepEqual(sent().slice(before).map((r) => [r.method, r.path]), [["DELETE", `/api/trust/${idOf(peer)}`]]);
  // Gone from the list, its focus goes to Add peer.
  more(peer).focus();
  shown().trusted = shown().trusted.filter((t) => t.name !== peer);
  draw();
  focused($("#add-peer-btn"));
}

async function defaultsLink() {
  const link = $("#trust-defaults");
  link.focus();
  await fire(link, "click");
  assert.ok($("#add-dialog").open, "where another peer's grants are chosen");
  await fire($("#add-cancel"), "click");
  focused(link);
}

(async () => {
  answer("GET /api/state", { ...state, me: { ...state.me, version } });
  answer("GET /api/invites", []);
  answer("GET /api/settings/history", { keep: 20, settings: [] });
  await load();
  navigate("#settings/peers");
  await settle();
  grouped();
  rows();
  otherRows();
  await details();
  await resets();
  await resetCancelled();
  await moreActions();
  await defaultsLink();
  assert.deepEqual(pageErrors, []);
  console.log("ok: the allowlist shows a compact row per peer, by machine, with its details and actions on demand");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
