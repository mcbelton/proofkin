// The connected peer cards from ui/app.js say how long an upgrade request waited, whether
// the peer drains, and offer Upgrade now (after asking) to a boss that controls the peer.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const menu = fs.readFileSync(path.join(path.dirname(process.argv[2]), "menu.js"), "utf8");
const start = app.indexOf("const peerUpgradePending =");
const end = app.indexOf("function resolvedRefusal(", start);
assert(start >= 0 && end > start, "read the web UI's connected peer cards");

const list = () => ({
  rows: [],
  append(...rows) { this.rows.push(...rows); },
  replaceChildren() { this.rows = []; },
  setAttribute() {},
});
const peers = list();
const elements = { "#peer-list": peers, "#peer-count": list(), "#trust-list": list() };
const state = { me: { name: "boss" }, peers: [], trusted: [] };
const asked = [];
const posted = [];
let confirmed = false;
const context = {
  state,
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
  confirmDialog: async (options) => { asked.push(options); return confirmed; },
  api: async (url, options) => { posted.push([url, JSON.parse(options.body)]); },
};
const { renderPeers, upgradeWaited } = vm.runInNewContext(
  `${menu};${app.slice(start, end)};({ renderPeers, upgradeWaited })`, context);

const text = (n) => typeof n === "string" ? n : (n.attrs.text ?? "") + n.children.map(text).join("");
const buttons = (n) => typeof n === "string" ? [] :
  [...(n.tag === "button" ? [n] : []), ...n.children.flatMap(buttons)];
const card = (fields) => {
  state.peers = [{
    id: "office2", short: "id", name: "office2", capabilities: [], version: "0.50.0",
    older_than_boss: true, upgrade_requests: true, can_upgrade: true, upgrade_to: "0.53.0",
    ...fields,
  }];
  renderPeers();
  return peers.rows[0];
};

const hour = 3600 * 1000;
assert.equal(upgradeWaited(0, 30 * 1000), "less than a minute");
assert.equal(upgradeWaited(0, 45 * 60 * 1000), "45 min");
assert.equal(upgradeWaited(0, 2 * hour), "2 h");
assert.equal(upgradeWaited(0, 2 * hour + 5 * 60 * 1000), "2 h 5 min");

const since = Date.now() - (hour + 5 * 60 * 1000);
const waiting = { version: "0.53.0", since_ms: since, draining: false, now: false, installing: false, steps_left: 0 };
let shown = text(card({ upgrade_status: "waiting", upgrade_wait: waiting }));
assert(shown.includes("upgrading to v0.53.0 when idle · waited 1 h 5 min"), shown);
assert(!shown.includes("Upgrading when idle"), "the wait replaces the old line");

shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, draining: true, steps_left: 2 } }));
assert(shown.includes("draining to upgrade to v0.53.0 · 2 steps left · waited 1 h 5 min"), shown);
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, draining: true, steps_left: 1 } }));
assert(shown.includes("draining to upgrade to v0.53.0 · 1 step left"), shown);

// Upgrade now only with control permission, and not while it is offline or already installing.
const labels = (c) => buttons(c).map((b) => text(b));
assert.deepEqual(labels(card({})).filter((l) => l.startsWith("Upgrade")), ["Upgrade to v0.53.0"]);
assert.deepEqual(labels(card({ can_control: true })).filter((l) => l.startsWith("Upgrade")),
  ["Upgrade to v0.53.0", "Upgrade now"]);
assert.deepEqual(labels(card({ can_control: true, can_upgrade: false })).filter((l) => l === "Upgrade now"),
  ["Upgrade now"]);
assert.deepEqual(labels(card({ can_control: true, availability: { standby: true } }))
  .filter((l) => l === "Upgrade now"), []);
assert.deepEqual(labels(card({ can_control: true, upgrade_status: "installing",
  upgrade_wait: { ...waiting, installing: true } })).filter((l) => l === "Upgrade now"), []);

(async () => {
  const now = () => buttons(card({ can_control: true })).find((b) => text(b) === "Upgrade now");
  await now().attrs.onclick();
  assert.equal(asked.length, 1);
  assert.equal(asked[0].title, "Upgrade office2 now?");
  assert.equal(asked[0].confirm, "Upgrade now");
  assert.equal(asked[0].danger, true);
  assert(asked[0].body.includes("v0.53.0"), asked[0].body);
  assert.deepEqual(posted, [], "Cancel asks nothing of the peer");

  confirmed = true;
  await now().attrs.onclick();
  assert.deepEqual(posted, [["/api/peers/upgrade", { peer: "office2", now: true }]]);

  await buttons(card({ can_control: true })).find((b) => text(b) === "Upgrade to v0.53.0").attrs.onclick();
  assert.deepEqual(posted[1], ["/api/peers/upgrade", { peer: "office2" }]);
  assert.equal(asked.length, 2, "the request when idle asks nothing first");
  console.log("ok: peer cards say how long an upgrade waited and offer Upgrade now with control");
})().catch((err) => { console.error(err); process.exit(1); });
