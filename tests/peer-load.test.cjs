// Badge labels and tooltips, from the same pure function the Squads card uses.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const start = app.indexOf("function availabilityNotice(");
const end = app.indexOf("function machineLine(", start);
assert(start >= 0 && end > start, "read the web UI's peer state and badge");
const state = { tasks: [] };
const { peerState, loadBadge } = vm.runInNewContext(
  `${app.slice(start, end)};({ peerState, loadBadge })`,
  { state, el: (tag, attrs) => ({ tag, ...attrs }) },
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

console.log("ok: peer load and its own task progress");
