// The machine line of a peer card: its resources, short and in full, or that none came.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const start = app.indexOf("function machineLine(");
const end = app.indexOf("const peerUpgradePending", start);
assert(start >= 0 && end > start, "read the web UI's machine line");
const state = { peers: [] };
const { machineLine } = vm.runInNewContext(
  `${app.slice(start, end)};({ machineLine })`,
  { state, el: (tag, attrs) => ({ tag, ...attrs }) },
);

const GIB = 2 ** 30;
const machine = {
  id: "0123456789abcdef", tasks_running: 1, checks_running: 0, checks_waiting: 0,
};
const line = (resources) => machineLine({ id: "1", name: "worker", machine: { ...machine, resources } });

const full = line({
  processors: 8,
  cpu_percent: 35,
  memory_total: 16 * GIB,
  memory_available: Math.ceil(1.4 * GIB),
  home_disk: { free: 400 * GIB, total: 500 * GIB },
  worktree_disks: [{ free: 30 * GIB, total: 100 * GIB }],
  worktrees_size: 7 * GIB,
});
assert.equal(full.class, "peer-machine");
assert.equal(full.text, "Machine 01234567 · 1 task running · 8 processors, 35% busy · "
  + "1.4 GiB of 16 GiB memory available · 30 GiB of 100 GiB disk free");
assert(full.title.endsWith("8 processors, 35% busy over the last minute; "
  + "1.4 GiB of 16 GiB memory available; disk: 400 GiB of 500 GiB free, 30 GiB of 100 GiB free; "
  + "worktrees take 7 GiB"), full.title);

// A machine that can't read its processor use or memory still says what it read.
assert.equal(line({ processors: 1, home_disk: { free: 12 * GIB, total: 64 * GIB } }).text,
  "Machine 01234567 · 1 task running · 1 processor · 12 GiB of 64 GiB disk free");

// An older agent sends no resources.
for (const none of [undefined, null, {}]) {
  const old = line(none);
  assert(old.text.endsWith(" · resources not reported"), old.text);
  assert(old.title.endsWith(" · resources not reported"), old.title);
}

console.log("ok: machine resources on peer cards");
