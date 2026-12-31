// The connected peer cards from ui/app.js say how long an upgrade request waited, what holds it
// (#2898), whether the peer drains, and offer Upgrade now (after asking) to a boss that controls
// the peer.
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
const state = { me: { name: "boss" }, peers: [], trusted: [] };
const asked = [];
const posted = [];
let confirmed = false;
const context = Object.assign(loadApp({}), {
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
  confirmDialog: async (options) => { asked.push(options); return confirmed; },
  api: async (url, options) => { posted.push([url, JSON.parse(options.body)]); },
});
const { renderPeers, upgradeWaited } = vm.runInContext(
  `${menu};${cards};({ renderPeers, upgradeWaited })`, context);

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
const waiting = { version: "0.53.0", since_ms: since, draining: false, now: false, installing: false, steps_left: 0, holds: [] };
let shown = text(card({ upgrade_status: "waiting", upgrade_wait: waiting }));
assert(shown.includes("waiting 1 h 5 min to upgrade to v0.53.0 when idle"), shown);
assert(!shown.includes("Upgrading when idle"), "the wait replaces the old line");

shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, draining: true, steps_left: 2 } }));
assert(shown.includes("draining to upgrade to v0.53.0 · 2 steps left · waited 1 h 5 min"), shown);
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, draining: true, steps_left: 1 } }));
assert(shown.includes("draining to upgrade to v0.53.0 · 1 step left"), shown);

// What holds it (#2898): a step by its plan, a round by its pull request, all of them, in words.
const step = { kind: "step", plan: 2558, step: "review" };
const round = { kind: "round", pull_request: 42, url: "https://github.com/o/r/pull/42", round: "review round 1 of 3" };
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, since_ms: Date.now() - 3 * hour, holds: [step] } }));
assert(shown.includes("waiting 3 h to upgrade to v0.53.0: step review of plan 2558 runs on it"), shown);
assert(!shown.includes("when idle"), "it says what it waits for instead");
assert(!/steps_left|draining|\{/.test(shown), `no raw fields: ${shown}`);
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, holds: [round] } }));
assert(shown.includes("waiting 1 h 5 min to upgrade to v0.53.0: review round 1 of 3 of pull request #42 runs on it"), shown);
shown = text(card({ upgrade_status: "waiting",
  upgrade_wait: { ...waiting, draining: true, steps_left: 2, holds: [step, round, { kind: "step", step: "build" }] } }));
assert(shown.includes("draining to upgrade to v0.53.0 · 2 steps left · waited 1 h 5 min: step review of plan 2558, "
  + "review round 1 of 3 of pull request #42 and step build run on it"), shown);
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, now: true, holds: [step] } }));
assert(shown.includes("stopping its tasks to upgrade to v0.53.0 now · waited 1 h 5 min: step review of plan 2558 runs on it"), shown);

// The steps pinned to it that wait for its upgrade as it drains (#4163), by their plans.
shown = text(card({ upgrade_status: "waiting",
  upgrade_wait: { ...waiting, draining: true, steps_left: 1, holds: [step] },
  waiting_for_upgrade: [{ kind: "step", plan: 4, step: "docs" }] }));
assert(shown.includes("1 step left · waited 1 h 5 min: step review of plan 2558 runs on it · step docs of plan 4 waits for the upgrade"), shown);
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, draining: true },
  waiting_for_upgrade: [{ kind: "step", plan: 4, step: "docs" }, { kind: "step", step: "build" }] }));
assert(shown.includes("step docs of plan 4 and step build wait for the upgrade"), shown);
shown = text(card({ upgrade_status: "waiting", upgrade_wait: { ...waiting, draining: true }, waiting_for_upgrade: [] }));
assert(!shown.includes("for the upgrade"), shown);

// Installing and restarting still leave the pinned steps waiting, even once the request ends. The
// boss may run a newer release by then than the one it asked for.
const pinned = [{ kind: "step", plan: 4, step: "docs" }, { kind: "step", plan: 5, step: "docs" }];
for (const [status, wait, words] of [
  ["installing", { ...waiting, draining: true, installing: true }, "installing v0.53.0"],
  ["restarting", null, "restarting onto its upgrade"],
]) {
  shown = text(card({ upgrade_status: status, upgrade_to: "0.54.0", upgrade_wait: wait, waiting_for_upgrade: pinned }));
  assert(shown.includes(`${words} · step docs of plan 4 and step docs of plan 5 wait for the upgrade`), shown);
  assert(!shown.includes("restarting on v"), shown);
}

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
  assert.equal(asked[0].confirm, "Upgrade office2 now");
  assert.equal(asked[0].danger, true);
  assert.equal(asked[0].irreversible, true);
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
