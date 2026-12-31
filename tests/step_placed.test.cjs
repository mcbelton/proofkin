// Why the boss sent a plan step where it runs or ran (#1943), on its card in Tasks (ui/app.js
// taskNode) and on its plan graph card (ui/plan-graph.js), from its card's `placed`
// (docs/plan-view-data.md): a queued step moved off a member whose connection dropped, a
// pinned step moved to a squad once its peer stayed away, a member skipped before its usual
// absence, and a step run again with more time after its timeout cancelled it while it merged.
// Both cards say only what they don't say already: its progress while that shows, or its
// note. Run on the small fake page of tests/fake-page.cjs; tests/ui.rs runs this with node.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Node, Element, document } = require("./fake-page.cjs");
const { loadApp, statement } = require("./app-loader.cjs");

const ui = path.join(__dirname, "..", "ui");
const moved = "moved here: w1: its connection dropped before the step started there";
const pinned = "moved here: w1 stayed away for 10 minutes, so it moved to #any: w1 is not connected";
const skipped = "on w2: w1 skipped: it is usually away 00:20–06:00 (6 of the last 7 days), which starts in 50 min, "
  + "and this step should take about 1 h 10 min";
const again = "run again with timeout=4h: its timeout=2h cancelled it while it merged its base branch";
const working = { phase: "running", text: "the model is working" };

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
const placedLine = (node) => node.querySelector(".step-placed")?.textContent ?? null;

// Its peer's progress says other things now: the card keeps why it went there.
for (const why of [moved, pinned, skipped, again]) {
  assert.equal(placedLine(card({ progress: working, card: { placed: why } })), why);
}
assert.equal(card({ progress: working, card: { placed: moved } }).querySelector(".step-placed").getAttribute("title"),
  "Why the boss sent it to this peer");
// Just sent, its progress says it: not twice.
assert.equal(placedLine(card({ progress: { phase: "queued", text: moved }, card: { placed: moved } })), null);
// What its progress keeps saying (who moved it) isn't said again; the rest is.
const byYou = "moved by you from w1 to #qa";
assert.equal(placedLine(card({
  progress: { phase: "running", text: `${byYou}; the model is working` }, card: { placed: `${byYou}; ${skipped}` },
})), skipped);
// Ended, it still says why it ran there, but for what its note says.
assert.equal(placedLine(card({ status: "done", finished_ms: 2, output: "Built it", card: { placed: pinned } })), pinned);
assert.equal(placedLine(card({ status: "done", finished_ms: 2, output: "Built it", note: again, card: { placed: again } })), null);
// Nothing kept, or an older agent's card: nothing said.
assert.equal(placedLine(card({ progress: working, card: {} })), null);
assert.equal(placedLine(card({ progress: working })), null);

// #2704's ship card on 12-14 (#2783): moved by you, CI fix 3 on its new peer says each fact once
// in one line, and the pull request it took over and was asked to follow isn't said beside it.
{
  const from = "belton-devbox";
  const checks = ["test", "windows / test-windows (half 1)", "windows / test-windows (half 2)", "windows / test-windows"];
  const shipped = card({
    step: "ship", target: "cpc3-peer2:proofkin", pull_request: true,
    progress: {
      phase: "running", since_ms: Date.now() - 14 * 60_000,
      text: `moved by you from ${from}; CI fix 3, asked for · attempt 1 of 2: the model is fixing failed checks `
        + `${checks.map((c) => `\`${c}\``).join(", ")}; took over the pull request from ${from}: moved by you`,
    },
    card: { peer: "cpc3-peer2", placed: `moved by you from ${from}; asked to follow the pull request from ${from}: moved by you` },
  });
  assert.equal(shipped.querySelector(".task-progress").textContent,
    "CI fix 3 (asked for) · attempt 1 of 2 · fixing `test` and 3 Windows checks · on cpc3-peer2 (moved by you from belton-devbox) for 14 min");
  assert.equal(placedLine(shipped), null, "the progress line says the move");
  assert.equal(shipped.textContent.split("moved by you").length - 1, 1, shipped.textContent);
  // A move with its reason keeps it, once; a move from another peer stays apart.
  assert.equal(page.stepStatusLine("moved by you from w1: w1 is busy; the model is working; "
    + "took over the pull request from w1: moved by you: w1 is busy; took over the pull request from w0: moved by you", "w2"),
  "on w2 (moved by you from w1: w1 is busy); the model is working; took over the pull request from w0: moved by you");
  // One check, or several of one workflow, said in short; other words as they were.
  assert.equal(page.stepStatusLine("CI fix 1 of 2 · attempt 2 of 2: the model is fixing failed check `CI / build`, going on", "w2"),
    "CI fix 1 of 2 · attempt 2 of 2 · fixing `CI / build`, going on");
  assert.equal(page.stepStatusLine("pull request #7: CI fix 2 of 2: fixing failed checks `ci / a`, `ci / b`", "w2"),
    "pull request #7: CI fix 2 of 2 · fixing 2 `ci` checks");
  assert.equal(page.stepStatusLine("attempt 1 of 2: editing src/a.rs", "w2"), "attempt 1 of 2: editing src/a.rs");
}

// A fan-in that ran out of time (#3830): how it goes on is a line of its own, whole, on the card
// and on its summary (no prompt yet), beside why it went there; and so is what its merge left.
const late = "join ran out of time on light; trying again on";
const escalations = [
  `${late} big`,
  `${late} light: no online member of #devs offers big`,
  `${late} light: its peer w1 has no code model`,
];
const line = (node, name) => node.querySelectorAll(`.step-${name}`).map((p) => p.textContent);
for (const why of escalations) {
  const fanIn = { step: "join", progress: { ...working, conflicts: 3 }, card: { placed: `${why}; ${moved}`, conflicts: 3 } };
  const summary = card({ ...fanIn, title: "Join them" });
  assert.deepEqual(line(summary, "escalation"), [why]);
  assert.deepEqual(line(summary, "conflicts"), ["Its merge left 3 conflicted files for its model"]);
  const whole = card({ ...fanIn, prompt: "Join them" });
  assert.deepEqual([line(whole, "escalation"), placedLine(whole)], [[why], moved]);
  // Its progress or its note says it: not twice.
  assert.deepEqual(line(card({ ...fanIn, progress: { phase: "queued", text: why } }), "escalation"), []);
  assert.deepEqual(line(card({ ...fanIn, status: "done", finished_ms: 2, note: why }), "escalation"), []);
}
const merged = (conflicts) => line(card({ status: "done", finished_ms: 2, card: { conflicts } }), "conflicts");
assert.deepEqual(merged(1), ["Its merge left 1 conflicted file for its model"]);
assert.deepEqual(merged(0), ["Its merge left no conflicted files for its model"]);
assert.deepEqual(merged(undefined), [], "another step, or an older member");

// ---------- its plan graph card ----------
const graphPage = loadApp({ document, Node, setTimeout, clearTimeout, console });
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-graph.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), graphPage, { filename: file });
}
const G = vm.runInContext("planGraph", graphPage);
const task = (id, step, status, more = {}) => ({
  id, plan: 1, step, status, target: "w2:app", prompt: `do ${step}`, provider: "copilot", started_ms: 1, ...more,
});
// Following a newer head, the old assignment isn't current, even after review ends.
const rejection = "following the open pull request again: git push failed: rejected";
const cause = "1 review thread needs you: its rounds are used up";
for (const progress of [
  { head: "new", waiting: "person", needs: { cause, threads: [], actions: [] }, text: rejection },
  { head: "new", waiting: "github", text: "Waiting for CI" },
]) {
  const ship = task(5, "ship", "running", {
    pull_request: true, card: { placed: rejection }, progress: { phase: "pull_request", ...progress },
  });
  const [node] = G.fromTasks([ship]).nodes;
  assert.equal(node.placed, null);
  assert.equal(node.activity, progress.needs?.cause ?? progress.text);
  assert.doesNotMatch(card(ship).textContent, /rejected/);
}
const tasks = [
  task(1, "build", "running", { progress: working, card: { peer: "w2", placed: moved } }),
  task(2, "fresh", "running", { after: ["build"], progress: { phase: "queued", text: skipped }, card: { peer: "w2", placed: skipped } }),
  task(3, "fix", "done", { after: ["build"], finished_ms: 2, output: "Fixed it", card: { peer: "w2", placed: pinned } }),
  task(4, "late", "done", { after: ["build"], finished_ms: 2, output: "Done", note: again, card: { peer: "w1", placed: again } }),
  task(5, "join", "running", { after: ["fix"], progress: { ...working, conflicts: 2 }, card: { peer: "w2", placed: escalations[0] } }),
];
const graph = G.fromTasks(tasks);
assert.deepEqual(JSON.parse(JSON.stringify(graph.nodes.map((n) => [n.id, n.placed]))), [
  ["build", moved], ["fresh", null], ["fix", pinned], ["late", null], ["join", escalations[0]],
]);
const box = new Element("div");
document.body.append(box);
G.show(box, graph, { label: "Plan 1", onActivate: () => {}, actionLabel: "Show its task" });
const at = (id) => box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === id);
const said = (id) => at(id).querySelectorAll('text[data-role="placed"]').map((t) => t.textContent).join(" ");
// On the card, under what it is doing now, and in its accessible name as the card says it.
assert.equal(said("build"), moved);
assert.equal(said("fix"), pinned);
assert.equal(said("fresh"), "", "its progress says it");
assert.equal(said("late"), "", "its note says it");
assert.equal(said("join"), escalations[0]);
assert.ok(at("join").getAttribute("aria-label").includes(", Its merge left 2 conflicted files for its model"),
  at("join").getAttribute("aria-label"));
const [now, placed] = ["now", "placed"].map((role) => at("build").querySelector(`text[data-role="${role}"]`));
assert.equal(placed.getAttribute("x"), now.getAttribute("x"), "it starts where what it does now does");
assert.ok(at("build").getAttribute("aria-label").includes(`, the model is working, ${moved}`), at("build").getAttribute("aria-label"));
box.remove();
console.log("ok: a step's card in Tasks and in the plan graph says why the boss sent it where it runs");
