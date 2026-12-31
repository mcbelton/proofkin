// Badge labels and tooltips, from the same pure function the Squads card uses.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { loadApp, slice } = require("./app-loader.cjs");

const state = { tasks: [] };
const { peerState, loadBadge } = vm.runInContext(
  `${slice("function availabilityNotice(", "function machineLine(")};({ peerState, loadBadge })`,
  Object.assign(loadApp({}), { state, el: (tag, attrs) => ({ tag, ...attrs }) }),
);

const peer = { id: "1", name: "worker", capabilities: ["copilot"] };
const idle = { running: 0, queued: 0, slots: 2, yours: 0 };
const openPr = {
  id: 5, step: "open-pr", target: "worker:proofkin", status: "running",
  progress: { text: "pull request #648: waiting for GitHub checks to pass" },
};
const otherTasks = [
  { ...openPr, step: "finished", status: "done" },
  { ...openPr, step: "elsewhere", target: "other:proofkin" },
];

function show(load, tasks, kind, text, squad = text) {
  const view = peerState({ ...peer, load }, tasks);
  assert.deepEqual([view.kind, view.text, view.squad], [kind, text, squad]);
  return view.title;
}

show(idle, otherTasks, "idle", "idle");
const busy = { ...idle, running: 1, queued: 1, yours: 1, waiting: { github: 1, owner: 2 } };
const title = show(busy, [openPr, ...otherTasks], "busy",
  "1/2 busy · 1 queued · 1 on GitHub · 2 for its owner",
  "1 running · 1 queued · 1 on GitHub · 2 for its owner");
assert(title.includes("1 running in 2 task slots; 1 queued for a slot; 1 of those are yours"));
assert(title.includes("1 waiting on GitHub (not using a slot)"));
assert(title.includes("2 waiting for its owner (not using a slot)"));
assert(title.includes("step open-pr: pull request #648: waiting for GitHub checks to pass"));
assert(!title.includes("finished") && !title.includes("elsewhere"));
show({ ...idle, queued: 1 }, [], "busy", "0/2 busy · 1 queued", "0 running · 1 queued");

for (const [kind, where, wait] of [
  ["github", "on GitHub", "external"], ["owner", "for its owner", "person"], ["team", "on its team", "external"],
]) {
  const load = { ...idle, waiting: { [kind]: 1 } };
  assert(show(load, [], "waiting", `waiting ${where}`).includes(`1 waiting ${where}`));
  const badge = loadBadge({ ...peer, load });
  assert.equal(badge.class, "badge waiting");
  assert.equal(badge["data-wait"], wait);
  show({ ...idle, waiting: { [kind]: 2 } }, [], "waiting", `2 waiting ${where}`);
}
const mixedLoad = { ...idle, waiting: { github: 1, team: 2 } };
const mixed = show(mixedLoad, [], "waiting", "3 waiting");
assert(mixed.includes("1 waiting on GitHub"));
assert(mixed.includes("2 waiting on its team"));
assert(!mixed.includes("#648"), "another requester's work is only shown as counts");
assert.equal(loadBadge({ ...peer, load: mixedLoad })["data-wait"], "external");
const needsOwner = { ...mixedLoad, waiting: { ...mixedLoad.waiting, owner: 1 } };
assert.equal(loadBadge({ ...peer, load: needsOwner })["data-wait"], "person", "an owner wait takes priority");

assert(show(idle, [openPr], "waiting", "waiting").includes(`step open-pr: ${openPr.progress.text}`));
assert(show(null, [openPr], "waiting", "waiting").includes("step open-pr"));
state.tasks = [openPr];
assert.equal(loadBadge({ ...peer, load: idle }).text, "waiting");
assert.equal(loadBadge({ ...peer, load: idle })["data-wait"], null, "an inferred wait has no reported cause");
state.tasks = [{ ...openPr, progress: { text: "fixing CI" } }];
assert(loadBadge({ ...peer, load: busy }).title.includes("step open-pr: fixing CI"));
assert.equal(loadBadge({ ...peer, load: busy })["data-wait"], null, "a busy peer is not only waiting");

const paused = { ...idle, paused: true, running: 1, waiting: { github: 1 } };
assert(show(paused, [openPr], "paused", "paused · finishing 2").startsWith("Paused by its owner"));
assert(show({ ...idle, paused: true }, [], "paused", "paused").startsWith("Paused by its owner"));
const locallyPaused = { ...peer, paused: true, load: null };
assert.equal(peerState(locallyPaused, [openPr]).text, "paused · finishing 1");
assert.equal(peerState(locallyPaused, []).text, "paused");
assert.equal(peerState(locallyPaused, []).title, "Paused by you");
assert.equal(loadBadge(locallyPaused).class, "badge paused");
assert.equal(loadBadge(locallyPaused).hidden, false);

// What holds the queue of a peer with free slots of its own (#4247): after the queue's count, the
// hold of the next queued task; any other hold is in the tooltip.
const GIB = 2 ** 30;
const load4 = { running: 1, queued: 1, slots: 4, yours: 1 };
const roomy = {
  id: "m1", tasks_running: 1, task_budget: 5, budgets: { enforced: { worker: 5 } }, checks_running: 0, checks_waiting: 0, check_slots: 2,
  resources: { cpu_percent: 20, memory_total: 64 * GIB, memory_available: 32 * GIB, home_disk: { total: 500 * GIB, free: 200 * GIB } },
};
const machineWith = (more = {}, resources = {}) => ({ ...roomy, ...more, resources: { ...roomy.resources, ...resources } });
const queuedStep = (text, more = {}) => ({
  id: 9, plan: 3, step: "build", target: "worker:proofkin", status: "running", progress: { phase: "queued", text }, ...more,
});
function held(machine, tasks, hold, { load = load4, ...more } = {}) {
  const view = peerState({ ...peer, load, machine, ...more }, tasks);
  const count = `${load.queued}${load.queue_limit ? ` of ${load.queue_limit}` : ""} queued${hold ? `: ${hold}` : ""}`;
  assert.deepEqual([view.text, view.squad],
    [`${load.running}/${load.slots} busy · ${count}`, `${load.running} running · ${count}`]);
  return view.title;
}
const lowMemory = { memory_available: 4.7 * GIB };
const forMemory = "waiting for memory: 4.7 GiB available, the floor is 6.4 GiB (next in line)";
assert.equal(peerState({ ...peer, load: load4, machine: machineWith({}, lowMemory) }, [queuedStep(forMemory)]).text,
  "1/4 busy · 1 queued: waiting for memory");
assert(held(machineWith({}, lowMemory), [queuedStep(forMemory)], "waiting for memory").includes(`step build: ${forMemory}`),
  "the measured detail stays in the tooltip");

// Another boss's task is queued: the peer says what its machine holds its queue for.
const says = (...holds) => ({ queue: { ranked: true, tasks: [], holds } });
const memoryHold = "waiting for memory: 4.7 GiB available, the floor is 6.4 GiB";
const diskHold = "waiting for disk space: 8.2 GiB free, the floor is 10 GiB";
const budgetHold = "waiting for a free slot on this machine: 5 of 5 in use";
held(machineWith(), [], null);
held(machineWith({}, lowMemory), [], "waiting for memory", { load: { ...load4, queue_limit: 10 }, ...says(memoryHold) });
held(machineWith(), [], "waiting for disk", says(diskHold));
held(machineWith({ tasks_running: 5 }), [], "machine at 5 of 5", says(budgetHold));
assert(held(machineWith(), [], "waiting for memory", says(memoryHold, diskHold, budgetHold))
  .includes("Also holding its queue: waiting for disk; machine at 5 of 5"));
// Its machine's readings alone don't say its queue is held: that task may wait only for a folder,
// the peer may start tasks whatever its floors (PROOFKIN_RESOURCE_FLOORS=off), or the count of a
// Windows host's tasks has its WSL guests' too, one of its own and four of theirs.
for (const machine of [
  machineWith({}, lowMemory),
  machineWith({}, { worktree_disks: [{ total: 100 * GIB, free: 8 * GIB }] }),
  machineWith({ tasks_running: 5 }),
]) assert(!held(machine, [], null).includes("olding its"));
// An agent in WSL counted with its Windows host: the host's memory and budget don't hold its
// queue, so only its own task's report says what does.
const hosts = machineWith({ tasks_running: 5, budgets: { enforced: { win: 5 } } }, lowMemory);
assert(!held(hosts, [], null).includes("olding its"));
held(hosts, [queuedStep("waiting for disk space: 8.2 GiB free, the floor is 10 GiB (next in line)")], "waiting for disk");

// The words for what the next queued task reports.
for (const [text, hold] of [
  ["waiting for disk space: 8.2 GiB free, the floor is 10 GiB (next in line)", "waiting for disk"],
  ["waiting for the processors: 95% busy over the last minute, the ceiling is 90% (next in line)", "waiting for CPU"],
  ["waiting for a check slot on this machine (1 check running)", "waiting for a check slot"],
  ["waiting for a free slot on this machine: 3 of 3 in use (1 task ahead)", "machine at 3 of 3"],
  ["CI fix 1 of 3: waiting for a free slot on this machine (next in line)", "machine at its task budget"],
  ["merge before opening: waiting for memory: 1.4 GiB available, the floor is 2 GiB (next in line)", "waiting for memory"],
  ["waiting for a free slot on worker (next in line)", null],
  // The hold of another peer, which this step left.
  ["it waited 5 minutes for its machine: waiting for memory: 1.4 GiB available, the floor is 2 GiB", null],
]) held(machineWith(), [queuedStep(text)], hold);

// Several: the next task's in the badge, the rest in the tooltip. Its place in the peer's queue
// says which task is next.
const both = held(machineWith(), [queuedStep(forMemory)], "waiting for memory", says(memoryHold, budgetHold));
assert(both.includes("Also holding its queue: machine at 5 of 5"));
const later = queuedStep("waiting for disk space: 8.2 GiB free, the floor is 10 GiB (1 task ahead)", { id: 8, step: "docs" });
const places = [{ place: 2, origin: { plan: 3, step: "docs" } }, { place: 1, origin: { plan: 3, step: "build" } }];
const two = held(machineWith(), [later, queuedStep(forMemory)], "waiting for memory",
  { load: { ...load4, queued: 2 }, queue: { ranked: true, tasks: places } });
assert(two.includes("Also holding its queue: waiting for disk"));

// The processors and check slots hold checks, not a task's start: the peer says what holds its
// machine's checks, which leaves the badge as it was and is in the tooltip.
const cpuHold = "waiting for the processors: 95% busy over the last minute, the ceiling is 90%";
const slotHold = "waiting for a check slot on this machine (2 checks running)";
const checksLine = (machine, ...check_holds) =>
  held(machine, [], null, { queue: { ranked: true, tasks: [], check_holds } })
    .match(/Holding its machine's checks: .*/)?.[0];
const busyChecks = machineWith({ checks_running: 2, checks_waiting: 1 }, { cpu_percent: 95 });
assert.equal(checksLine(busyChecks, cpuHold, slotHold),
  "Holding its machine's checks: waiting for CPU; waiting for a check slot");
// It starts checks however busy its processors are (PROOFKIN_RESOURCE_FLOORS=off).
assert.equal(checksLine(busyChecks, slotHold), "Holding its machine's checks: waiting for a check slot");
// A Windows host's two check slots are full; the two of its idle WSL guest are counted with them.
assert.equal(checksLine(machineWith({ checks_running: 2, checks_waiting: 1, check_slots: 4 }), slotHold),
  "Holding its machine's checks: waiting for a check slot");
// A peer on an older release doesn't say, and its readings can't tell.
assert.equal(checksLine(busyChecks), undefined);
assert.equal(checksLine(machineWith({ checks_waiting: 1, check_slots: undefined })), undefined);
// What holds its queue too is said once.
assert(!held(machineWith({ checks_waiting: 1 }, lowMemory), [], "waiting for memory",
  { queue: { ranked: true, tasks: [], holds: [memoryHold], check_holds: [memoryHold] } }).includes("machine's checks"));

// As before: every slot busy, nothing queued, only folder waits, or no hold reported (an older
// peer).
const crowded = machineWith({ tasks_running: 5 }, lowMemory);
const allBusy = held(crowded, [queuedStep("waiting for a free slot on worker (next in line)")], null,
  { load: { ...load4, running: 4 }, ...says(memoryHold) });
assert(!allBusy.includes("olding its queue"));
assert.equal(peerState({ ...peer, load: { ...load4, queued: 0 }, machine: crowded }, []).text, "1/4 busy");
held(crowded, [queuedStep("waiting for folder proofkin: another task works there (next in line)")], null);
held(undefined, [], null);

console.log("ok: peer load and its own task progress");
