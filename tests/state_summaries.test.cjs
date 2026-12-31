// A plan's steps drawn from GET /api/state's summaries alone, no task's output read (#3505), run
// by src/ui/live.rs's tests with the summaries of a failed step and a cancelled one on stdin as
// JSON ({ "failed": ..., "cancelled": ... }): the failed step's card on the plan graph says why
// it failed, its model, and the waits its Timeline draws; the cancelled step's plan says
// "Earlier, work was cancelled by you at …" under the plan its work goes on in.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");
const { Element, Node, document } = require("./fake-page.cjs");

const { failed, cancelled } = JSON.parse(fs.readFileSync(0, "utf8"));
for (const row of [failed, cancelled]) assert.ok(!("output" in row), `a summary, not the task: ${JSON.stringify(row)}`);

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, HTMLElement: Element, setTimeout, clearTimeout, console });
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-graph.js", "plan-family.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
sandbox.stamp = (ms) => `T${ms}`;
const G = vm.runInContext("planGraph", sandbox);

const graph = G.fromTasks([failed]);
const [node] = graph.nodes;
assert.equal(node.failure, failed.reason);
assert.deepEqual(JSON.parse(JSON.stringify(node.waited)), failed.card.waits, "the waits its Timeline draws");
const box = new Element("div");
box.clientWidth = 1440;
document.body.append(box);
G.show(box, graph, { label: `Plan ${failed.plan}`, now: failed.finished_ms, onActivate: () => {}, actionLabel: "Show its task" });
const card = box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === failed.step);
const said = (role) => card.querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent).join(" ");
const name = card.getAttribute("aria-label");
assert.ok(name.includes(`Failed: ${failed.reason}`), name);
assert.ok(said("model").startsWith(`Model ${failed.card.model.name}`), said("model"));
assert.ok(name.includes(said("model")), name);

const history = vm.runInContext("planStopHistory", sandbox)(cancelled);
assert.equal(history, `Earlier, ${cancelled.step} was cancelled by you at T${cancelled.finished_ms}.`);
console.log("ok");
