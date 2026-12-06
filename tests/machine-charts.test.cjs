// Each machine under Peers (#1112): its last hour of CPU, memory and disk as small charts,
// what each check typically costs there, and its older peers named with the release to
// upgrade to. Numbers only; text, never markup or style attributes.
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
  `${code};({ peerRows, peerMachineGroups, machineGroupRow, machineCharts })`,
  { el: (tag, attrs, ...children) => ({ tag, attrs, children: children.flat().filter(Boolean) }) },
);
const plain = (value) => JSON.parse(JSON.stringify(value));

const GIB = 2 ** 30;
const MIN = 60_000;
const now = 1_700_000_000_000;
const devbox = "0123456789abcdef";
const sample = (minutesAgo, cpu, available, free) => ({
  at_ms: now - minutesAgo * MIN,
  cpu_percent: cpu,
  memory_total: 32 * GIB,
  memory_available: available,
  disks: [{ free, total: 500 * GIB }, { free: 900 * GIB, total: 1000 * GIB }],
  tasks: 1,
  checks: 1,
});
const history = {
  [devbox]: [
    // Older than the hour: left out.
    sample(61, 99, 1 * GIB, 1 * GIB),
    sample(30, 5, 24 * GIB, 400 * GIB),
    sample(1, 100, 8 * GIB, 250 * GIB),
    sample(0, 35, 16 * GIB, 300 * GIB),
  ],
};
const machine = { id: devbox, tasks_running: 2, checks_running: 1, checks_waiting: 0, check_slots: 2 };
const peers = [
  {
    name: "w1",
    version: "0.54.0",
    machine,
    load: { slots: 2 },
    check_costs: [
      { folder: "app", check: "claims", millis: 810_000, peak_memory: 12 * GIB, cpu_millis: 2_400_000 },
      { folder: "app", check: "fmt", millis: 4_000 },
      { folder: "web", check: "lint", millis: 20_000, peak_memory: 300 * 2 ** 20 },
    ],
  },
  {
    name: "w2",
    version: "0.53.0",
    machine,
    load: { slots: 2 },
    telemetry_note: "history and check costs not reported: v0.54.0; upgrade to report them",
  },
  {
    name: "old",
    telemetry_note: "resources not reported: v0.52.0; upgrade to report them",
  },
];

// Three charts of 30 two-minute columns: the most in each, null where no sample fell.
const groups = plain(vmApi.peerMachineGroups(peers, history, now));
const [box, unreported] = groups;
assert.deepEqual(box.charts.map((c) => [c.label, c.said]), [
  ["CPU", "5%–100%, now 35%"],
  ["Memory", "8 GiB–24 GiB, now 16 GiB available"],
  ["Disk", "250 GiB–400 GiB, now 300 GiB free"],
]);
const [cpu, memory, disk] = box.charts.map((c) => c.columns);
assert.equal(cpu.length, 30);
assert.equal(cpu[15], 5, "half an hour ago");
assert.equal(cpu[29], 100, "the last two minutes: the most of 100% and 35%");
assert.equal(cpu.filter((v) => v !== null).length, 2);
assert.equal(memory[15], 25, "8 of 32 GiB in use");
assert.equal(memory[29], 75, "the most in use: 24 of 32 GiB");
// The fullest disk: the one with 250 GiB of 500 GiB free is half used, the other 10%.
assert.equal(disk[29], 50);
assert.equal(disk[15], 20);

// Each check's typical cost there, by peer and folder; a value not measured is left out.
assert.deepEqual(box.costs, [
  "w1 in app: claims 14 min, 12 GiB peak memory, 40 min of processor time; fmt 4.0 s",
  "w1 in web: lint 20 s, 300 MiB peak memory",
]);
// Older peers name the release that reports what they leave out.
assert.deepEqual(box.notes, [
  "w2 (v0.53.0): history and check costs not reported: v0.54.0; upgrade to report them",
]);
assert.equal(unreported.title, "Machine not reported");
assert.deepEqual(unreported.notes, [
  "old (an older release): resources not reported: v0.52.0; upgrade to report them",
]);

// The machine's row: the heading and numbers, then a chart per resource with a bar per two
// minutes (its height in eighths), the costs and the notes, as text only.
const row = plain(vmApi.machineGroupRow(box));
const [heading, stats, charts, costs, notes] = row.children;
assert.equal(heading.attrs.text, "Machine 01234567");
assert.match(stats.attrs.text, /2 of 4 tasks · 1 of 2 checks$/);
assert.equal(charts.attrs.class, "machine-charts");
const [cpuChart] = charts.children;
assert.equal(cpuChart.attrs.role, "img");
assert.equal(cpuChart.attrs["aria-label"], "CPU over the last hour: 5%–100%, now 35%");
const [label, bars, said] = cpuChart.children;
assert.equal(label.attrs.text, "CPU");
assert.equal(said.attrs.text, "5%–100%, now 35%");
assert.equal(bars.children.length, 30);
assert.equal(bars.children[0].attrs.class, "chart-bar empty");
assert.equal(bars.children[15].attrs.class, "chart-bar h0");
assert.equal(bars.children[29].attrs.class, "chart-bar h8");
assert.equal(costs.attrs.class, "machine-costs");
assert.deepEqual(costs.children[1].children.map((li) => li.attrs.text), box.costs);
assert.deepEqual(notes.children.map((n) => n.attrs.text), box.notes);
const nodes = (node) => [node, ...(node.children ?? []).flatMap(nodes)];
for (const node of nodes(row)) {
  assert.equal(node.attrs.style, undefined);
  assert.equal(node.attrs.innerHTML, undefined);
}

// Without samples (none yet, or all older than the hour) there are no charts.
assert.deepEqual(plain(vmApi.machineCharts([], now)), []);
assert.deepEqual(plain(vmApi.machineCharts([sample(61, 50, GIB, GIB)], now)), []);
const quiet = plain(vmApi.peerMachineGroups([{ name: "q", machine }], {}, now))[0];
assert.equal(plain(vmApi.machineGroupRow(quiet)).children.length, 2, "heading and numbers only");

// Older peers alone still get a machine row with their notes.
assert.deepEqual(
  plain(vmApi.peerRows([peers[2]], {}, now)).map((r) => (r.peer ? r.peer.name : r.notes)),
  [["old (an older release): resources not reported: v0.52.0; upgrade to report them"], "old"],
);

// A peer whose owner withholds its machine's readings from this agent (#1214) is named with
// why, not with a release to upgrade to.
const withheld = {
  name: "carol-pc",
  version: "0.60.0",
  load: { slots: 2, room: true, machine_withheld: true },
  telemetry_note: "machine readings not shared with this agent: it sends only its free slots and whether it has room",
};
assert.deepEqual(
  plain(vmApi.peerRows([withheld], {}, now)).map((r) => (r.peer ? r.peer.name : r.notes)),
  [[`carol-pc: ${withheld.telemetry_note}`], "carol-pc"],
);

console.log("ok: machine charts, check costs and upgrade notes");
