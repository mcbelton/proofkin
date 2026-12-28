// Test the availability menus using the same DOM-building code as the page.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const workers = fs.readFileSync(process.argv[3], "utf8");
const menu = fs.readFileSync(path.join(__dirname, "..", "ui", "menu.js"), "utf8");
const workerCode = workers.slice(workers.indexOf("function workerOnline("), workers.indexOf("// ---------- new worker"));
const calls = [];
const confirmations = [];
let confirm = false;
let error = null;
const state = { peers: [], tasks: [] };
const page = loadApp({
  state, workerState: { loaded: false },
  document: { activeElement: null, getElementById: () => null },
  ICONS: {}, loadWorkers() {},
}, slice("function availabilityNotice(", "function renderPeers("));
Object.assign(page, {
  el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean), hidePopover() {} }),
  avatar: () => null, icon: () => null,
  renderPeers() {}, focusLost: () => false,
  confirmDialog: (details) => { confirmations.push(details); return confirm; },
  api: async (route, options) => {
    calls.push([route, JSON.parse(options.body)]);
    if (error) throw new Error(error);
  },
});
const { peerAvailabilityMenu, peerState, workerNode, workerStatus, deferWhileMenuOpen, availabilityPending } = vm.runInContext(
  [menu, workerCode, "({ peerAvailabilityMenu, peerState, workerNode, workerStatus, deferWhileMenuOpen, availabilityPending })"].join(String.fromCharCode(10)),
  page,
);

function findAll(node, test) {
  if (!node?.tag) return [];
  return [...(test(node) ? [node] : []), ...node.children.flatMap((child) => findAll(child, test))];
}
const items = (node) => findAll(node, (n) => /^menuitem/.test(n.attrs.role ?? ""));
const itemText = (item) => findAll(item, (n) => n.tag === "span" && !n.attrs.class && n.attrs.text)[0].attrs.text;
// The choices as the menu lists them: * marks the current one.
const choices = (node) => items(node).map((item) => `${item.attrs["aria-checked"] === "true" ? "*" : ""}${itemText(item)}` +
  `${item.attrs["aria-disabled"] === "true" ? " (disabled)" : ""}`).join(" | ");
const choose = (node, text) => items(node).find((item) => itemText(item) === text).attrs.onclick({});

async function cases() {
  const base = { name: "devbox", id: "peer1", capabilities: ["copilot"] };
  const fallback = peerAvailabilityMenu(base);
  assert.equal(fallback.tag, "button");
  assert.equal(fallback.attrs["aria-label"], "Pause devbox for this agent");

  const peer = { ...base, can_control: true, availability: { steps: ["step ship of run run1"] } };
  // A setting, not a status: the button says what it sets, the status is the chip by the name.
  const [button] = findAll(peerAvailabilityMenu(peer), (n) => n.attrs["aria-haspopup"] === "menu");
  assert.equal(button.attrs["aria-label"], "Availability for devbox");
  assert.deepEqual(button.children, ["Availability"]);
  // While it saves, it says so, and its name says so first too.
  availabilityPending.add("peer-control-peer1");
  const [saving] = findAll(peerAvailabilityMenu(peer), (n) => n.attrs["aria-haspopup"] === "menu");
  assert.deepEqual([saving.children, saving.attrs["aria-label"]], [["Saving…"], "Saving availability for devbox"]);
  availabilityPending.delete("peer-control-peer1");
  assert.equal(choices(peerAvailabilityMenu(peer)), "*Online | Paused | Offline when idle | Offline now…");
  await choose(peerAvailabilityMenu(peer), "Online");
  assert.equal(calls.length, 0, "the current choice sends nothing");
  peer.load = { paused: true };
  assert.equal(choices(peerAvailabilityMenu(peer)), "Online | *Paused | Offline when idle | Offline now…");
  peer.availability.pause = "at_your_request";
  assert.match(peerState(peer, []).title, /^Paused at your request/);
  peer.availability.waiting_for_idle = 1;
  assert.equal(choices(peerAvailabilityMenu(peer)), "Online | Paused | *Offline when idle | Offline now…");
  assert.equal(peerState(peer, []).text, "going offline when idle · 1 step left");
  peer.availability.standby = true;
  assert.equal(choices(peerAvailabilityMenu(peer)),
    "Online | Paused (disabled) | Offline when idle (disabled) | *Offline (disabled)");
  assert.equal(peerState(peer, []).text, "offline at your request");
  peer.availability.pause = "paused";
  assert.equal(peerState(peer, []).text, "offline (standby)");
  await choose(peerAvailabilityMenu(peer), "Online");
  assert.deepEqual(calls.pop(), ["/api/peers/peer1/control", { state: "online", now: false }]);

  peer.availability.standby = false;
  await choose(peerAvailabilityMenu(peer), "Offline now…");
  assert.equal(calls.length, 0, "cancelling does not send anything");
  assert.match(confirmations[0].body, /This stops step ship of run run1/);
  assert.match(confirmations[0].body, /Auto-resume/);
  confirm = true;
  await choose(peerAvailabilityMenu(peer), "Offline now…");
  assert.deepEqual(calls.pop(), ["/api/peers/peer1/control", { state: "offline", now: true }]);
  error = "the owner chose to stay paused";
  await choose(peerAvailabilityMenu(peer), "Online");
  const inline = peerAvailabilityMenu(peer).children.find((node) => node.attrs.role === "alert");
  assert.equal(inline.attrs.text, error);
  error = null;

  const worker = { name: "devbox", id: "peer1", providers: [], folders: [], process: { state: "stopped" } };
  // Its row's first menu: More… follows it.
  const workerMenu = () => findAll(workerNode(worker), (n) => n.attrs.class === "availability-control")[0];
  assert.equal(choices(workerMenu()), "Online | Paused (disabled) | Offline when idle (disabled) | *Offline (disabled)");
  await choose(workerMenu(), "Online");
  assert.deepEqual(calls.pop(), ["/api/workers/devbox/control", { state: "online", now: false }]);
  state.peers = [peer];
  worker.process.state = "running";
  assert.equal(workerStatus(worker)[0], "going offline when idle · 1 step left");
  peer.availability.waiting_for_idle = null;
  await choose(workerMenu(), "Offline when idle");
  assert.deepEqual(calls.pop(), ["/api/workers/devbox/control", { state: "offline", now: false }]);

  // A list doesn't redraw under an open menu: it does once the menu closes.
  let redrawn = 0;
  const redraw = () => { redrawn += 1; };
  assert.equal(deferWhileMenuOpen([null, { querySelector: () => null }], redraw), false);
  assert.equal(deferWhileMenuOpen([{ querySelector: () => ({}) }], redraw), true);
  assert.equal(redrawn, 0);
  const [pop] = findAll(workerMenu(), (n) => n.attrs.role === "menu");
  pop.attrs.ontoggle({ newState: "closed" });
  pop.attrs.ontoggle({ newState: "closed" });
  assert.equal(redrawn, 1);

  console.log("ok: peer and worker menus, drain and standby, and offline confirmation");
}

cases().catch((error) => { console.error(error); process.exitCode = 1; });
