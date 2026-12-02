// Test the availability menus using the same DOM-building code as the page.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const workers = fs.readFileSync(process.argv[3], "utf8");
const peerCode = app.slice(app.indexOf("function availabilityNotice("), app.indexOf("function renderPeers("));
const workerCode = workers.slice(workers.indexOf("function workerOnline("), workers.indexOf("async function setStartWithOwner("));
const calls = [];
const confirmations = [];
let confirm = false;
let error = null;
const state = { peers: [], tasks: [] };
const { peerAvailabilityMenu, peerState, workerNode, workerStatus } = vm.runInNewContext(
  [peerCode, workerCode, "({ peerAvailabilityMenu, peerState, workerNode, workerStatus })"].join(String.fromCharCode(10)),
  {
    state, workerState: { loaded: false },
    el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
    avatar: () => null, icon: () => null, ICONS: {},
    renderPeers() {}, loadWorkers() {}, focusLost: () => false,
    confirmDialog: (details) => { confirmations.push(details); return confirm; },
    api: async (route, options) => {
      calls.push([route, JSON.parse(options.body)]);
      if (error) throw new Error(error);
    },
  },
);

function find(node, tag) {
  if (!node?.tag) return null;
  if (node.tag === tag) return node;
  return node.children.map((child) => find(child, tag)).find(Boolean);
}

async function cases() {
  const base = { name: "devbox", id: "peer1", capabilities: ["copilot"] };
  const fallback = peerAvailabilityMenu(base);
  assert.equal(fallback.tag, "button");
  assert.equal(fallback.attrs["aria-label"], "Pause devbox for this agent");

  const peer = { ...base, can_control: true, availability: { steps: ["step ship of run run1"] } };
  const menu = () => find(peerAvailabilityMenu(peer), "select");
  assert.equal(menu().value, "online");
  assert.equal(find(menu(), "optgroup").attrs.label, "Offline");
  assert.equal(find(menu(), "optgroup").children.map((option) => option.attrs.text).join(" | "), "When idle | Now…");
  peer.load = { paused: true };
  assert.equal(menu().value, "paused");
  peer.availability.pause = "at_your_request";
  assert.match(peerState(peer, []).title, /^Paused at your request/);
  peer.availability.waiting_for_idle = 1;
  assert.equal(menu().value, "offline");
  assert.equal(peerState(peer, []).text, "going offline when idle · 1 step left");
  peer.availability.standby = true;
  assert.equal(menu().value, "off");
  assert.equal(peerState(peer, []).text, "offline at your request");
  peer.availability.pause = "paused";
  assert.equal(peerState(peer, []).text, "offline (standby)");
  await menu().attrs.onchange({ currentTarget: { value: "online" } });
  assert.deepEqual(calls.pop(), ["/api/peers/peer1/control", { state: "online", now: false }]);

  peer.availability.standby = false;
  await menu().attrs.onchange({ currentTarget: { value: "now" } });
  assert.equal(calls.length, 0, "cancelling does not send anything");
  assert.match(confirmations[0].body, /This stops step ship of run run1/);
  assert.match(confirmations[0].body, /Auto-resume/);
  confirm = true;
  await menu().attrs.onchange({ currentTarget: { value: "now" } });
  assert.deepEqual(calls.pop(), ["/api/peers/peer1/control", { state: "offline", now: true }]);
  error = "the owner chose to stay paused";
  await menu().attrs.onchange({ currentTarget: { value: "online" } });
  const inline = peerAvailabilityMenu(peer).children.find((node) => node.attrs.role === "alert");
  assert.equal(inline.attrs.text, error);
  error = null;

  const worker = { name: "devbox", id: "peer1", providers: [], folders: [], process: { state: "stopped" } };
  const workerMenu = () => find(workerNode(worker), "select");
  assert.equal(workerMenu().value, "off");
  await workerMenu().attrs.onchange({ currentTarget: { value: "online" } });
  assert.deepEqual(calls.pop(), ["/api/workers/devbox/control", { state: "online", now: false }]);
  state.peers = [peer];
  worker.process.state = "running";
  assert.equal(workerStatus(worker)[0], "going offline when idle · 1 step left");
  await workerMenu().attrs.onchange({ currentTarget: { value: "offline" } });
  assert.deepEqual(calls.pop(), ["/api/workers/devbox/control", { state: "offline", now: false }]);

  console.log("ok: peer and worker menus, drain and standby, and offline confirmation");
}

cases().catch((error) => { console.error(error); process.exitCode = 1; });
