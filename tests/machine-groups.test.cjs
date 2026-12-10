// The connected peers list by machine: each machine's resources, its tasks out of its budget,
// its checks out of its slots and the floors or ceiling it crosses; older agents last.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const code = slice("function machineGib(", "function machineResources(")
  + slice("function peerRows(", "function resolvedRefusal(");
const vmApi = vm.runInContext(
  `${code};({ peerRows, peerMachineGroups, machineGroupRow })`,
  Object.assign(loadApp({}), {
    el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }),
    // What avatar() is asked to draw: a machine's mark (#1816), drawn in tests/avatars.test.cjs.
    avatar: (who) => ({ tag: "avatar", attrs: { ...who }, children: [] }),
  }),
);
// Values from the vm's realm, as plain data here.
const plain = (value) => JSON.parse(JSON.stringify(value));
const peerRows = (peers) => plain(vmApi.peerRows(peers));
const peerMachineGroups = (peers) => plain(vmApi.peerMachineGroups(peers));
const machineGroupRow = (group, same) => plain(vmApi.machineGroupRow(group, same));

const GIB = 2 ** 30;
const roomy = {
  processors: 8,
  cpu_percent: 35,
  memory_total: 32 * GIB,
  memory_available: 20 * GIB,
  home_disk: { free: 400 * GIB, total: 500 * GIB },
  worktree_disks: [{ free: 60 * GIB, total: 100 * GIB }],
};
const machine = (id, extra) => ({
  id, tasks_running: 2, checks_running: 1, checks_waiting: 0, check_slots: 2, ...extra,
});
const devbox = "0123456789abcdef";
const laptop = "fedcba9876543210";
const peers = [
  { name: "belton-devbox", machine: machine(devbox, { resources: roomy }), load: { slots: 2 } },
  { name: "laptop", machine: machine(laptop, { tasks_running: 0, checks_running: 0 }) },
  { name: "old-agent" },
  { name: "belton-devbox2", machine: machine(devbox, { resources: roomy }), load: { slots: 2 } },
];

// Peers on one machine together, in the order the first of each came; older agents last.
const groups = peerMachineGroups(peers);
assert.deepEqual(groups.map((g) => [g.title, g.peers.map((p) => p.name)]), [
  ["Machine 01234567", ["belton-devbox", "belton-devbox2"]],
  ["Machine fedcba98", ["laptop"]],
  ["Machine not reported", ["old-agent"]],
]);
// CPU, memory available out of total, the least disk free, tasks out of the sum of the
// agents' slots, checks out of the check slots.
assert.deepEqual(groups[0].stats, [
  "CPU 35%", "20 GiB of 32 GiB memory available", "60 GiB disk free", "2 of 4 tasks", "1 of 2 checks",
]);
assert.deepEqual(groups[0].warnings, []);
// An agent that sends no resources; one without a load report counts for two slots.
assert.deepEqual(groups[1].stats, ["resources not reported", "0 of 2 tasks", "0 of 2 checks"]);

// A budget the agents report replaces the sum of their slots; floors and the ceiling crossed
// show as warnings, by the agent's own limits or the defaults, once per machine.
const short = {
  ...roomy,
  cpu_percent: 95,
  memory_available: Math.ceil(1.4 * GIB),
  memory_total: 16 * GIB,
  worktree_disks: [{ free: 6 * GIB, total: 50 * GIB }],
};
const crowded = peerMachineGroups([
  { name: "a", machine: machine(devbox, { resources: short, task_budget: 3, checks_waiting: 2 }) },
  { name: "b", machine: machine(devbox, { resources: short, task_budget: 3, checks_waiting: 2 }) },
])[0];
assert.deepEqual(crowded.stats, [
  "CPU 95%", "1.4 GiB of 16 GiB memory available", "6 GiB disk free", "2 of 3 tasks", "1 of 2 checks",
  "2 waiting for a check slot",
]);
assert.deepEqual(crowded.warnings, [
  "Memory under its floor: 1.4 GiB available, the floor is 2 GiB",
  "Disk under its floor: 6 GiB free, the floor is 10 GiB",
  "CPU over its ceiling: 95% busy, the ceiling is 90%",
]);
const limited = peerMachineGroups([{
  name: "c",
  machine: machine(devbox, {
    resources: roomy,
    limits: { memory_floor: 24 * GIB, disk_floor: 80 * GIB, cpu_ceiling: 30 },
  }),
}])[0];
assert.deepEqual(limited.warnings, [
  "Memory under its floor: 20 GiB available, the floor is 24 GiB",
  "Disk under its floor: 60 GiB free, the floor is 80 GiB",
  "CPU over its ceiling: 35% busy, the ceiling is 30%",
]);

// Each machine's row: a heading with its whole id in the tooltip, its numbers on one line
// and a warning chip for each crossing.
const row = machineGroupRow(crowded);
assert.equal(row.tag, "li");
assert.equal(row.attrs.class, "machine-group");
const [heading, stats, chips] = row.children;
assert.equal(heading.tag, "h3");
assert.equal(heading.attrs.text, "Machine 01234567");
assert.equal(heading.attrs.title, `Machine ${devbox}`);
// After its name, the machine's mark (#1816), drawn from the id its agents report; silent, as the
// heading beside it says the machine.
assert.deepEqual(heading.children, [
  { tag: "avatar", attrs: { key: `machine:${devbox}`, kind: "machine", title: "Machine 01234567", text: null }, children: [] },
]);
assert.deepEqual(machineGroupRow(groups[2]).children[0].children, [], "no machine reported, no mark");
// The machine this agent runs on says so, under its heading.
const mine = machineGroupRow(groups[0], "Same machine as boss (this agent)");
assert.deepEqual(mine.children.map((c) => c.attrs.class), ["machine-name", "machine-same", "machine-stats"]);
assert.equal(mine.children[1].children.join(""), "Same machine as boss (this agent)");
assert.match(stats.attrs.text, /^CPU 95% · 1\.4 GiB of 16 GiB memory available · /);
assert.deepEqual(chips.children.map((c) => [c.attrs.class, c.attrs.text]),
  crowded.warnings.map((text) => ["badge warn", text]));
assert.equal(machineGroupRow(groups[0]).children.length, 2, "no warnings, no chips");

// The list's rows: no machine rows while no peer reports one, else each before its peers.
assert.deepEqual(peerRows([{ name: "x" }, { name: "y" }]), [{ peer: { name: "x" } }, { peer: { name: "y" } }]);
assert.deepEqual(peerRows(peers).map((r) => r.peer ? r.peer.name : r.title), [
  "Machine 01234567", "belton-devbox", "belton-devbox2", "Machine fedcba98", "laptop",
  "Machine not reported", "old-agent",
]);

console.log("ok: peers grouped by machine");
