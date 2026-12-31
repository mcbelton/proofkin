// Names the page shows (#1890), run by tests/ui.rs on ui/index.html's own header, peers card,
// allowlist, conversation and Rename dialog (tests/fake-page.cjs) with ui/app.js's own functions:
// the header shows the owner's display name, else the profile's name; a peer you renamed shows
// by its shown-as name on its card, its allowlist entry, in the conversation, in a message's
// mention chip and in Move to…, its
// real name in its tooltip and accessible description; Rename… sets or clears that name, saying
// nothing changes on the peer and a refusal in the server's words; cleared, the real name shows
// again; and the display name a peer sends for its owner shows with it.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");
const { app, loadApp, slice, statement, take } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
mount(index, "div", 'class="me" aria-label="This agent"');
mount(index, "section", 'class="card" aria-labelledby="peers-h"');
mount(index, "section", 'class="card" aria-labelledby="trust-h"');
mount(index, "div", 'class="feed" id="feed"');
mount(index, "dialog", 'id="peer-name-dialog"');

const office = "a".repeat(64);
const w1 = "b".repeat(64);
const state = {
  me: { name: "boss", profile: "boss", display_name: null, short: "boss", id: "c".repeat(64), providers: [], ui_hosts: [] },
  peers: [
    { id: office, short: "aaaa…aaaa", name: "belton-devbox-office2", version: "0.60.0", capabilities: ["copilot"],
      shown_as: "Office 2", display_name: "Ada Lovelace" },
    { id: w1, short: "bbbb…bbbb", name: "w1", version: "0.60.0", capabilities: [] },
  ],
  trusted: [
    { id: office, name: "belton-devbox-office2", connected: true, shown_as: "Office 2" },
    { id: w1, name: "w1", connected: true, shown_as: null },
  ],
  peerNames: { "belton-devbox-office2": "Office 2" },
  squads: [],
  tasks: [],
  ignored: [],
  feed: [
    { kind: "chat", from: "belton-devbox-office2", from_id: office, text: "Built it", ts: 1,
      shown_as: "Office 2", display_name: "Ada Lovelace" },
    { kind: "chat", from: "w1", from_id: w1, text: "Checked it", ts: 2, shown_as: null, display_name: null },
    { kind: "chat", from: "boss", text: "Shipping", ts: 3, self: true, display_name: "Belton Albert" },
  ],
};
const stubs = new Map();
const sandbox = Object.assign(loadApp({}), {
  document, Node, state, innerWidth: 1280, innerHeight: 900, requestAnimationFrame() {},
  localStorage: { getItem: () => null, setItem() {} },
  avatar: () => null,
  loadBadge: () => null,
  machineLine: () => null,
  providerLabel: (c) => c,
  peerReportsPause: () => false,
  deferWhileMenuOpen: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
  renderMeAvatar() {},
  renderSquads() {},
  renderTasks() {},
  renderPlansDialog() {},
  renderPrivateFeed() {},
  getStartedNode: () => null,
  stamp: () => "now",
  chatRefs: () => ({ mentions: new Map(), issues: null }),
  markdownShown: { chat: (text) => sandbox.el("div", { class: "bubble", text }) },
  savingPause: false,
  ICONS: { trash: [] },
});
// The page's own elements, and a stand-in for those of Settings renderMe also fills.
sandbox.$ = (sel) => document.querySelector(sel) ?? stubs.get(sel) ?? stubs.set(sel, new Element("div")).get(sel);
vm.runInContext([
  slice("const peerUpgradePending =", "function resolvedRefusal("),
  statement("const FEED_SHOW_KEY"),
  statement("let feedShow"),
  statement("let chatRefsDrawn"),
].join("\n"), sandbox, { filename: "app.js" });
vm.runInContext(fs.readFileSync(path.join(ui, "menu.js"), "utf8"), sandbox, { filename: "menu.js" });
const run = (code) => vm.runInContext(code, sandbox);

// The page wires the Rename dialog as app.js's start does.
for (const wired of [
  '$("#peer-name-cancel").addEventListener("click", () => $("#peer-name-dialog").close());',
  '$("#peer-name-dialog").addEventListener("close", closedPeerNameDialog);',
  '$("#peer-name-form").addEventListener("submit", submitPeerName);',
]) {
  assert.ok(app.includes(wired), wired);
  run(wired);
}
assert.match(app, /"#peer-name-dialog"[^\]]*\]\) guardDialog/, "guarded: Escape closes it");

/** The name it shows, its tooltip and its accessible description. */
const named = (node) => [node.textContent, node.getAttribute("title"), node.getAttribute("aria-description")];
const real = "Real name: belton-devbox-office2";

// The header: the profile's name while no display name is set, the display name once it is,
// with the profile in its tooltip and description.
run("renderMe()");
assert.deepEqual(named($("#me-name")), ["boss", "", ""]);
state.me.display_name = "Belton Albert";
run("renderMe()");
assert.deepEqual(named($("#me-name")), ["Belton Albert", "Profile boss", "Profile boss"]);
state.me.display_name = null;
run("renderMe()");
assert.deepEqual(named($("#me-name")), ["boss", "", ""]);

/** Connected peer `id`'s card, and its row on the allowlist. */
const card = (id) => document.querySelectorAll("#peer-list li.peer")
  .find((li) => li.querySelector(`[data-rename="${id}"]`));
const row = (id) => $(`#trust-peer-${id}`);
const drawn = () => {
  run("renderPeers(); renderFeed()");
  return {
    connected: card(office), allowlisted: row(office),
    other: card(w1), lines: $("#feed").querySelectorAll(".msg .meta"),
  };
};

// Renamed: its card, its allowlist entry and its line in the conversation show the name you
// gave it, its real name in the tooltip and the accessible description; a peer you didn't
// rename shows its real name, as before. Its card and its line say its owner's display name.
let page = drawn();
assert.deepEqual(named(page.connected.querySelector(".name")), ["Office 2", real, real]);
assert.deepEqual(named(page.allowlisted.querySelector(".name")), ["Office 2", real, real]);
assert.deepEqual(named(page.other.querySelector(".name")), ["w1", "w1", null]);
assert.equal(page.connected.querySelector(".peer-details-toggle, .peer-toggle").getAttribute("aria-label"), "Details of Office 2");
assert.equal(page.connected.querySelector(".peer-owner").textContent, " · owned by Ada Lovelace");
assert.equal(page.other.querySelector(".peer-owner"), null, "a peer that says no display name");
const [fromOffice, fromW1, mine] = page.lines;
assert.equal(fromOffice.textContent, "Office 2 (Ada Lovelace) · now");
assert.deepEqual(named(fromOffice.children[0]), ["Office 2", real, real]);
assert.equal(fromW1.textContent, "w1 · now");
assert.equal(mine.textContent, "Belton Albert (you) · now", "your own line with your display name");
state.feed[2].display_name = null;
page = drawn();
assert.equal(page.lines[2].textContent, "You · now", "and as before without one");

// Move to… offers it by its shown-as name and sends its real name.
const [option] = run('moveChoices({ target: "w1:data" }).map(moveOption)');
assert.deepEqual([option.value, option.textContent, option.getAttribute("title"), option.getAttribute("aria-description")],
  ["@belton-devbox-office2", "@Office 2", real, real]);
// A task's title names its peer so too.
const parts = run('peerTargetParts("belton-devbox-office2:app", "Step impl · copilot → ")');
assert.deepEqual(Array.from(parts, (p) => (typeof p === "string" ? p : named(p))),
  ["Step impl · copilot → ", ["Office 2:app", real, real]]);
assert.equal(run('peerTargetText("@belton-devbox-office2:app")'), "@Office 2:app");

// A message that mentions it shows its chip by its shown-as name, its real name in its tooltip
// and accessible description (markdown.js, with the page's own chatRefs).
vm.runInContext(fs.readFileSync(path.join(ui, "markdown.js"), "utf8"), sandbox, { filename: "markdown.js" });
Object.assign(sandbox, { avatars: { design: () => ({ from: [200] }) }, tracker: null });
run(take("chatRefs"));
const mentions = () => Array.from(run('mdRefs("Ask @belton-devbox-office2 and @w1.", chatRefs())'))
  .filter((n) => typeof n !== "string").map(named);
assert.deepEqual(mentions(), [["@Office 2", real, real], ["@w1", null, null]]);

const requests = [];
let answer = null;
sandbox.api = (url, options) => {
  requests.push([url, options.method, JSON.parse(options.body)]);
  return new Promise((resolve, reject) => { answer = { resolve, reject }; });
};

(async () => {
  // Rename… in its allowlist row's More… opens the dialog on the name it is shown by, which
  // says nothing changes on the peer.
  const more = () => $(`#trust-more-${office}`);
  more().focus();
  $(`#trust-more-${office}-menu`).showPopover();
  const rename = page.allowlisted.querySelectorAll("[role=menuitem]")
    .find((item) => item.querySelector(".visually-hidden").textContent === "Rename Office 2");
  await fire(rename, "click");
  const dialog = $("#peer-name-dialog");
  const input = $("#peer-name");
  assert.ok(dialog.open);
  assert.equal($("#peer-name-h").textContent, "Rename Office 2");
  assert.equal(input.value, "Office 2");
  assert.equal(document.activeElement, input);
  assert.match($("#peer-name-intro").textContent,
    /^Its real name is belton-devbox-office2\. .*nothing changes on the peer/);
  const save = $("#peer-name-save");

  // A name the agent refuses shows under the field in its words, keeping what was typed.
  input.value = "w1";
  let submitted = fire($("#peer-name-form"), "submit");
  assert.deepEqual([save.textContent, save.disabled], ["Saving…", true], "it says it saves");
  answer.reject(new Error("\"w1\" is already the name of peer w1: pick another name"));
  await submitted;
  assert.ok(dialog.open);
  assert.equal($("#peer-name-error").textContent, "\"w1\" is already the name of peer w1: pick another name");
  assert.equal(input.getAttribute("aria-invalid"), "true");
  assert.equal(input.value, "w1");
  assert.deepEqual([save.textContent, save.disabled], ["Save name", false]);

  // Cleared: the real name shows again everywhere, with no tooltip or description of a real
  // name, and the focus goes back to the row's More…, drawn again.
  input.value = "  ";
  submitted = fire($("#peer-name-form"), "submit");
  answer.resolve({ id: office, name: "belton-devbox-office2", shown_as: null });
  await submitted;
  assert.deepEqual(requests.map(([url, method, body]) => [url, method, body.name]), [
    [`/api/peers/${office}/shown-as`, "PUT", "w1"],
    [`/api/peers/${office}/shown-as`, "PUT", ""],
  ]);
  assert.ok(!dialog.open);
  assert.deepEqual(Object.keys(state.peerNames), [], "it shows no peer by another name");
  page = { connected: card(office), allowlisted: row(office), lines: $("#feed").querySelectorAll(".msg .meta") };
  for (const name of [page.connected.querySelector(".name"), page.allowlisted.querySelector(".name")]) {
    assert.deepEqual(named(name), ["belton-devbox-office2", "belton-devbox-office2", null]);
  }
  assert.equal(page.lines[0].textContent, "belton-devbox-office2 (Ada Lovelace) · now");
  assert.equal(page.lines[0].children[0].getAttribute("aria-description"), null);
  assert.equal(run('peerTargetText("belton-devbox-office2:app")'), "belton-devbox-office2:app");
  assert.deepEqual(mentions(), [["@belton-devbox-office2", null, null], ["@w1", null, null]]);
  assert.equal(document.activeElement, more());
  console.log("ok: the header shows the owner's display name; a renamed peer shows its shown-as name with its real name in its tooltip until it is cleared; a peer's owner's display name shows");
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
