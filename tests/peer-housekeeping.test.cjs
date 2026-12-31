// Cases for a connected peer's footprint and last cleanup (ui/app.js renderPeers, #1614), run
// by tests/ui.rs: its card's details show what its work keeps on disk (its worktrees, their
// build caches, its task branches and the model's session logs, with their sizes) and when it
// last cleaned up and what that removed, as its agent last reported them, on ui/index.html's
// own Connected peers card (tests/fake-page.cjs) with app.js's $ and el. Its machine line's
// tooltip says what the model's session logs take. A peer that reports no footprint shows none.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, document, mount } = require("./fake-page.cjs");
const { loadApp, slice } = require("./app-loader.cjs");

const index = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
mount(index, "section", 'class="card" aria-labelledby="peers-h"');
mount(index, "section", 'class="card" aria-labelledby="trust-h"');

const state = { me: { name: "release-boss" }, peers: [], trusted: [] };
const sandbox = Object.assign(loadApp({}), {
  document, Node, state,
  avatar: () => null,
  loadBadge: () => null,
  // Which time each line shows, in Unix milliseconds, whatever the clock's time zone.
  stamp: (ms) => `[${ms}]`,
  deferWhileMenuOpen: () => false,
  hideResolvedRefusals() {},
  renderTaskOptions() {},
  syncEditorModels() {},
});
vm.runInContext(`"use strict";\n${slice("const peerUpgradePending =", "function resolvedRefusal(")}`, sandbox, { filename: "app.js" });

const GIB = 2 ** 30;
const MIB = 2 ** 20;
const none = { count: 0, bytes: 0 };
const hex = (c) => c.repeat(64);
const peer = (c, name, more) => ({
  id: hex(c), short: `${c.repeat(4)}…${c.repeat(4)}`, name, version: "0.57.0", capabilities: [], ...more,
});
const machine = (id, resources) => ({ id, tasks_running: 0, checks_running: 0, checks_waiting: 0, resources });
const cleanup = (at, removed) => ({
  at, session_logs: none, task_branches: none, idle_caches: none, build_trees: none, deferred: 0, failed: 0, ...removed,
});

state.peers = [
  peer("a", "builder", {
    machine: machine("0123456789abcdef", { processors: 8, worktrees_size: 32 * GIB, session_logs_size: 3 * GIB }),
    housekeeping: {
      at: 1_796_000_000,
      footprint: {
        worktrees: 3, worktree_bytes: 2 * GIB, build_cache_bytes: 30 * GIB,
        task_branches: 14, session_logs: 40, session_log_bytes: 3 * GIB,
      },
      last_cleanup: cleanup(1_795_998_500, {
        session_logs: { count: 2, bytes: GIB }, task_branches: { count: 1, bytes: 0 },
      }),
    },
  }),
  // Measured, before its first pass: one of each, sizes under a GiB in their own units.
  peer("b", "fresh", {
    housekeeping: {
      at: 1_796_000_100,
      footprint: {
        worktrees: 1, worktree_bytes: 1536 * MIB, build_cache_bytes: 0,
        task_branches: 1, session_logs: 1, session_log_bytes: 512 * 1024,
      },
    },
  }),
  // A pass that removed each kind.
  peer("c", "tidy", {
    housekeeping: {
      at: 1_796_000_200,
      footprint: { worktrees: 0, worktree_bytes: 0, build_cache_bytes: 0, task_branches: 0, session_logs: 0, session_log_bytes: 0 },
      last_cleanup: cleanup(1_796_000_150, {
        session_logs: { count: 3, bytes: 300 * MIB }, task_branches: { count: 1, bytes: 0 },
        idle_caches: { count: 2, bytes: 12 * GIB }, build_trees: { count: 1, bytes: 41 * GIB },
      }),
    },
  }),
  // A pass that removed nothing, left build trees for later and couldn't remove some.
  peer("d", "stuck", {
    housekeeping: {
      at: 1_796_000_300,
      footprint: { worktrees: 2, worktree_bytes: GIB, build_cache_bytes: 90 * GIB, task_branches: 2, session_logs: 5, session_log_bytes: 20 * MIB },
      last_cleanup: cleanup(1_796_000_250, { deferred: 2, failed: 3 }),
    },
  }),
  // An older peer reports no footprint, nor what its session logs take.
  peer("e", "older", { version: "0.56.0", machine: machine("fedcba9876543210", { processors: 4, worktrees_size: 7 * GIB }) }),
  // Another person's peer that withholds its machine's readings from this boss (#1214).
  peer("f", "withheld", { load: { machine_withheld: true, room: true }, housekeeping: null }),
];
vm.runInContext("renderPeers()", sandbox);

const cards = () => document.querySelectorAll("#peer-list li.peer");
const card = (name) => cards().find((c) => c.querySelector(".name").textContent === name);
const lines = (name) => {
  const shown = card(name).querySelector(".peer-housekeeping");
  return shown && [shown.querySelector(".peer-footprint"), shown.querySelector(".peer-cleanup")];
};
assert.equal(cards().length, 6);

// Its footprint and last cleanup are in its details, under its machine line, hidden while its
// card is compact: its total, then each kind with its size, and what the pass removed, when.
const builder = card("builder");
const details = builder.querySelector(".peer-details");
const shown = builder.querySelector(".peer-housekeeping");
assert.ok(details.contains(shown), "they're in its details");
assert.ok(details.hidden, "its card is compact until Details opens it");
const order = details.children.map((c) => c.className);
assert.ok(order.indexOf("peer-machine") < order.indexOf("peer-housekeeping"), order.join(", "));
const [footprint, last] = lines("builder");
assert.equal(footprint.textContent,
  "Footprint: 35 GiB · 3 worktrees (2 GiB) · build caches (30 GiB) · 14 task branches · 40 model session logs (3 GiB)");
assert.equal(footprint.getAttribute("title"), "What its work keeps on disk: its worktrees, their build caches, "
  + "its folders' task branches and the model's session logs. Measured [1796000000000].");
assert.equal(last.textContent, "Last cleanup [1795998500000]: removed 2 model session logs and 1 task branch (1 GiB freed)");
assert.equal(last.querySelector(".warn-text"), null, "nothing failed");
// Its machine line's tooltip says what its session logs take, beside its worktrees.
assert.match(builder.querySelector(".peer-machine").getAttribute("title"),
  /; worktrees take 32 GiB; model session logs take 3 GiB$/);

// Before its first pass it says so; one of each is said as one, and a size under a GiB in its
// own unit, as proofkin worktrees says it.
assert.deepEqual(lines("fresh").map((l) => l.textContent), [
  "Footprint: 1.5 GiB · 1 worktree (1.5 GiB) · build caches (0 B) · 1 task branch · 1 model session log (512 KiB)",
  "No cleanup yet: it cleans up hourly and when a task ends",
]);

// Each kind a pass removed, with the space they all freed.
assert.deepEqual(lines("tidy").map((l) => l.textContent), [
  "Footprint: 0 B · 0 worktrees (0 B) · build caches (0 B) · 0 task branches · 0 model session logs (0 B)",
  "Last cleanup [1796000150000]: removed 3 model session logs, 1 task branch, 2 idle worktrees' build caches "
    + "and 1 build tree past its cap (53.2 GiB freed)",
]);

// What it left for later, and in amber what it couldn't remove and where its owner reads why.
const [, stuck] = lines("stuck");
assert.equal(stuck.textContent, "Last cleanup [1796000250000]: removed nothing; 2 build trees past their cap are "
  + "cleared before their worktrees' next task; 3 couldn't be removed or looked at. "
  + "On its machine, proofkin worktrees --profile <its profile> says why.");
assert.equal(stuck.querySelector(".warn-text").textContent,
  "; 3 couldn't be removed or looked at. On its machine, proofkin worktrees --profile <its profile> says why.");
assert.equal(vm.runInContext("cleanupText", sandbox)({
  idle_caches: { count: 1, bytes: 5 * GIB }, build_trees: none, deferred: 1,
}), "removed 1 idle worktree's build caches (5 GiB freed); 1 build tree past its cap is cleared before its worktree's next task");

// An older peer, or one that withholds its machine's readings, shows neither.
for (const name of ["older", "withheld"]) {
  assert.equal(card(name).querySelector(".peer-housekeeping"), null, name);
}
assert.match(card("older").querySelector(".peer-machine").getAttribute("title"), /; worktrees take 7 GiB$/);

// No style attributes: the page's Content-Security-Policy blocks them.
const walk = (node) => [node, ...node.children.flatMap(walk)];
for (const node of cards().map((c) => c.querySelector(".peer-housekeeping")).filter(Boolean).flatMap(walk)) {
  assert.equal(node.getAttribute("style"), null);
}

console.log("ok: a peer's details show its footprint and last cleanup");
