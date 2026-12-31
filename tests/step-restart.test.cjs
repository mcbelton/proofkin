// What became of a plan step its run waited for at a peer when the boss restarted (#1991), on
// its card in Tasks (ui/app.js taskNode) and on its plan graph card (ui/plan-graph.js), from
// the task's `restart` ({ sent_again, peer, text }, src/plan/restarts.rs StepRestart): sent
// again to its peer; resumed automatically as new work, its peer having stopped it with "no
// longer waits for it"; or not sent again, and why. Neither card says twice what its progress
// or note says already. Run on the small fake page of tests/fake-page.cjs; tests/ui.rs runs
// this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, Element, document } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
// The words of src/plan/restarts.rs's StepRestart::rejoined, resent and not_sent.
const rejoined = { sent_again: true, peer: "w2", text: "sent again to w2 after the restart" };
const resent = {
  sent_again: true, peer: "w2",
  text: "w2 had stopped it before the restarted run sent it again: it is sent again as new work, for machine reasons",
};
const ended = {
  sent_again: false, peer: "w2",
  text: "not sent again to w2 after the restart: its run had ended first, and w2 is told to stop it",
};
const gone = {
  sent_again: false, peer: "w2",
  text: "not sent again to w2 after the restart: its run doesn't go on after the restart, and w2 is told to stop it",
};
const working = { phase: "running", text: "the model is working" };
const resumedFull = "Resumed automatically w2 had stopped it with “no longer waits for it” before the restarted run "
  + "sent it again, so it is sent again as new work, for machine reasons, not as a failure";

// ---------- its card in Tasks ----------
const page = Object.assign(loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON =")), {
  document, Node, HTMLElement: Element,
  state: { tasks: [], runs: [] },
  openResults: new Map(), stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "5 min", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", icon: () => null, ICONS: {},
  renderMarkdown: (text) => document.createTextNode(text),
});
const card = (more) => page.taskNode({
  id: 7, step: "build", plan: 3, provider: "copilot", target: "w2:app", started_ms: 1, status: "running", ...more,
});
const line = (node) => node.querySelector(".step-restart");
const said = (node) => line(node)?.textContent ?? null;
const warns = (node) => /\bwarn-text\b/.test(line(node).getAttribute("class"));

// Sent again to the peer that still had it: said plainly, not as a warning.
const again = card({ progress: working, restart: rejoined });
assert.equal(said(again), "Sent again to w2 after the restart");
assert.equal(warns(again), false);
assert.equal(line(again).querySelector(".badge"), null);
assert.equal(line(again).getAttribute("title"), "What became of this step when the boss restarted");

// Its peer stopped it with "no longer waits for it": resumed automatically, as new work, and
// not as a warning. While its progress (or later its note) says the boss's words, the card
// says only what they don't.
const resumed = card({ status: "waiting", restart: resent });
assert.equal(said(resumed), resumedFull);
assert.equal(line(resumed).querySelector(".badge").textContent, "Resumed automatically");
assert.equal(warns(resumed), false);
const short = "Resumed automatically w2 had stopped it with “no longer waits for it” after the restart";
assert.equal(said(card({ progress: { phase: "running", text: `${resent.text}; the model is working` }, restart: resent })), short);
assert.equal(said(card({ status: "done", finished_ms: 2, output: "Built it", note: resent.text, restart: resent })), short);
// Ended (its retry failed or not), the card still says it was resumed.
assert.equal(said(card({ status: "failed", finished_ms: 2, output: "error", restart: resent })), resumedFull);

// Not sent again, and why: a warning, in the boss's words.
for (const r of [ended, gone]) {
  const node = card({ status: "cancelled", finished_ms: 2, output: "cancelled", restart: r });
  assert.equal(said(node), `${r.text.charAt(0).toUpperCase()}${r.text.slice(1)}`);
  assert.equal(warns(node), true);
  assert.equal(line(node).querySelector(".badge"), null);
}

// Words a newer boss uses that this page doesn't know: shown as they are.
const other = { sent_again: true, peer: "w2", text: "sent again to w2 once it came back" };
assert.equal(said(card({ progress: working, restart: other })), "Sent again to w2 once it came back");
// No restart, or an older boss's card: nothing said.
assert.equal(said(card({ progress: working })), null);
assert.equal(said(card({ progress: working, restart: null })), null);

// ---------- its plan graph card ----------
const graphPage = loadApp({ document, Node, setTimeout, clearTimeout, console });
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-graph.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), graphPage, { filename: file });
}
const G = vm.runInContext("planGraph", graphPage);
const task = (id, step, status, more = {}) => ({
  id, plan: 1, step, status, target: "w2:app", prompt: `do ${step}`, provider: "copilot", started_ms: 1, ...more,
});
const tasks = [
  task(1, "build", "running", { progress: working, card: { peer: "w2" }, restart: rejoined }),
  task(2, "test", "waiting", { after: ["build"], restart: resent }),
  task(3, "docs", "cancelled", { after: ["build"], finished_ms: 2, output: "cancelled", restart: ended }),
  task(4, "ship", "waiting", { after: ["test"] }),
];
const graph = G.fromTasks(tasks);
const resumedLine = "Resumed automatically: w2 had stopped it with “no longer waits for it” before the restarted run "
  + "sent it again, so it is sent again as new work, for machine reasons, not as a failure";
assert.deepEqual(JSON.parse(JSON.stringify(graph.nodes.map((n) => [n.id, n.restart]))), [
  ["build", "Sent again to w2 after the restart"],
  ["test", resumedLine],
  ["docs", "Not sent again to w2 after the restart: its run had ended first, and w2 is told to stop it"],
  ["ship", null],
]);
const box = new Element("div");
document.body.append(box);
G.show(box, graph, { label: "Plan 1", onActivate: () => {}, actionLabel: "Show its task" });
const at = (id) => box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === id);
const drawn = (id) => at(id).querySelectorAll('text[data-role="restart"]').map((t) => t.textContent).join(" ");
// On the card, wrapped as it needs, and in its accessible name as the card says it.
assert.equal(drawn("build"), "Sent again to w2 after the restart");
assert.equal(drawn("test"), resumedLine);
assert.equal(drawn("ship"), "");
assert.ok(at("build").getAttribute("aria-label").includes(", Sent again to w2 after the restart"), at("build").getAttribute("aria-label"));
assert.ok(at("docs").getAttribute("aria-label").includes("its run had ended first, and w2 is told to stop it"),
  at("docs").getAttribute("aria-label"));
box.remove();
console.log("ok: a step's card in Tasks and in the plan graph says what became of it when the boss restarted");
