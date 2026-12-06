// The machine limits dialog for a peer this agent controls: it shows the limits the peer
// reports, exactly, sends them back with each empty field at its default, and says which
// field is wrong before sending anything.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");

const app = fs.readFileSync(process.argv[2], "utf8");
const start = app.indexOf("function limitSize(");
const end = app.indexOf("/** Opens the machine limits", start);
assert(start >= 0 && end > start, "the limits form's helpers");
const vmApi = vm.runInNewContext(`${app.slice(start, end)};({ peerLimitsFields, peerLimitsBody })`, {});
const plain = (value) => JSON.parse(JSON.stringify(value));
const fields = (limits) => plain(vmApi.peerLimitsFields(limits));
const body = (typed) => plain(vmApi.peerLimitsBody(typed));

const GIB = 2 ** 30;
// Shown exactly, so saving again changes nothing; none set shows every field empty.
assert.deepEqual(fields({ memory_floor: 4 * GIB, disk_floor: 512 * 2 ** 20, cpu_ceiling: 85, machine_tasks: 3 }), {
  slots: "", queue: "", memory: "4 GiB", disk: "512 MiB", cpu: "85", tasks: "3",
});
assert.deepEqual(fields({ disk_floor: 1500 }), { slots: "", queue: "", memory: "", disk: "1500", cpu: "", tasks: "" });
assert.deepEqual(fields(undefined), { slots: "", queue: "", memory: "", disk: "", cpu: "", tasks: "" });

// What is typed goes as the peer's whole limits: empty fields back to their defaults.
assert.deepEqual(body({ memory: " 4GiB ", disk: "", cpu: "85", tasks: "3" }), {
  body: { reset: true, memory_floor: "4GiB", cpu_ceiling: 85, machine_tasks: 3 },
});
assert.deepEqual(body({ memory: "", disk: "", cpu: "", tasks: "" }), { body: { reset: true } });
assert.deepEqual(body(fields({ memory_floor: 4 * GIB, disk_floor: 20 * GIB })), {
  body: { reset: true, memory_floor: "4 GiB", disk_floor: "20 GiB" },
});

// A ceiling outside 1 to 100% or a budget under one task names its field and isn't sent.
for (const cpu of ["0", "101", "8.5", "lots"]) {
  assert.deepEqual(body({ memory: "", disk: "", cpu, tasks: "" }), {
    field: "cpu", problem: "Processor ceiling: enter a whole percentage from 1 to 100.",
  }, cpu);
}
for (const tasks of ["0", "-1", "2.5"]) {
  assert.deepEqual(body({ memory: "", disk: "", cpu: "", tasks }), {
    field: "tasks", problem: "Tasks on its machine: enter a whole number, at least 1.",
  }, tasks);
}

console.log("ok: a controlled peer's machine limits");
