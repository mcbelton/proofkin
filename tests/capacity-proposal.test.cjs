// The boss's capacity proposals on each machine under Peers (#1114): what it proposes for which
// peer, the evidence it saw, the limits it changes, when, and what became of it (applied within
// the owner's ranges, sent to the owner, or not sent). Text only, never markup or styles.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const section = (start, end) => {
  const first = app.indexOf(start);
  const last = app.indexOf(end, first);
  assert(first >= 0 && last > first, start);
  return app.slice(first, last);
};
const code = section("function machineGib(", "function machineResources(")
  + section("function spanText(", "function progressTime(")
  + section("function peerRows(", "function resolvedRefusal(");
const vmApi = vm.runInNewContext(
  `${code};({ peerMachineGroups, machineGroupRow })`,
  {
    el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
    stamp: (ms) => `at ${ms}`,
  },
);
const plain = (value) => JSON.parse(JSON.stringify(value));

const now = 1_700_000_000_000;
const machine = { id: "0123456789abcdef", tasks_running: 4, checks_running: 2, checks_waiting: 1, check_slots: 2 };
const evidence = [
  "memory went under 2 GiB 4 times in the last hour",
  "2 cargo builds overlapped",
];
const peers = [
  {
    name: "w1",
    machine,
    load: { slots: 2 },
    capacity_proposal: {
      peer: "w1", text: "suggest a machine task budget of 3", evidence, changed: ["tasks on this machine 3"],
      at_ms: now, status: "offered", why: "automatic limits are off",
    },
  },
  {
    name: "w2",
    machine,
    load: { slots: 2 },
    capacity_proposal: {
      peer: "w2", text: "suggest 3 tasks at once", evidence: ["tasks waited 5 times"], changed: ["tasks at once 3"],
      at_ms: now - 1000, status: "applied",
    },
  },
  { name: "w3", machine, load: { slots: 2 }, capacity_proposal: null },
];

const [group] = plain(vmApi.peerMachineGroups(peers, {}, now));
assert.deepEqual(group.proposals.map((p) => [p.peer, p.said]), [
  ["w1", "Sent to w1's owner to apply on its own page: automatic limits are off"],
  ["w2", "Applied within w2's owner's ranges"],
]);

const row = plain(vmApi.machineGroupRow(group));
const proposals = row.children.filter((c) => c.attrs.class === "machine-proposal");
assert.equal(proposals.length, 2, "one per peer with a proposal, after the machine's numbers");
assert.equal(row.children.at(-1), proposals[1]);
const [offered, applied] = proposals;
assert.equal(offered.attrs.role, "group");
assert.equal(offered.attrs["aria-label"], "Capacity proposal for w1");
const [what, list, change, status] = offered.children;
assert.equal(what.attrs.text, "Capacity proposal for w1: suggest a machine task budget of 3");
assert.equal(list.attrs["aria-label"], "Evidence");
assert.deepEqual(list.children.map((li) => li.attrs.text), evidence);
assert.equal(change.attrs.text, `Changes tasks on this machine 3 · at ${now}`);
assert.equal(status.attrs.class, "badge warn");
assert.equal(status.attrs.text, "Sent to w1's owner to apply on its own page: automatic limits are off");
assert.equal(applied.children.at(-1).attrs.class, "badge ok");

// Kept (not sent): the reason the boss gives.
const kept = plain(vmApi.peerMachineGroups([{
  name: "w4", machine, load: { slots: 2 },
  capacity_proposal: { peer: "w4", text: "t", evidence: [], changed: [], at_ms: now, status: "kept", why: "w4 is not connected" },
}], {}, now))[0];
assert.equal(kept.proposals[0].said, "Not sent: w4 is not connected");

// A machine without proposals: heading and numbers only, as before.
const quiet = plain(vmApi.peerMachineGroups([{ name: "q", machine }], {}, now))[0];
assert.deepEqual(quiet.proposals, []);
assert.equal(plain(vmApi.machineGroupRow(quiet)).children.length, 2);

const nodes = (node) => [node, ...(node.children ?? []).flatMap(nodes)];
for (const node of nodes(row)) {
  assert.equal(node.attrs.style, undefined);
  assert.equal(node.attrs.innerHTML, undefined);
}

console.log("ok: the machine card shows the boss's capacity proposals with their evidence");
