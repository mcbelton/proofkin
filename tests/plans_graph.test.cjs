// Cases for the Plans view (issue #1499): its graph (ui/plans-graph.js) and its drawing
// (ui/plans-view.js), run by tests/ui.rs in node, a section each. The graph has no DOM: it is
// loaded with the scripts it reads plans with (ui/plan-graph.js, ui/plan-family.js), after
// app.js's functions (tests/app-loader.cjs), in the order the page loads them, and the view after
// it, drawing on the small fake page of tests/fake-page.cjs, where text is measured at a fixed
// width per character (planGraph.measure). They read a fake state of the plans the boss ran on
// 2026-12-07 at 22:13 PT: two chains, the second of which has a plan that waits for an issue of
// the first too, two side plans, one of them paused, a plan whose pull request waits for CI, a
// plan that ended in the last day and one that ended before, and a wait on an issue no plan
// works on. The graph's sections:
// - `plans`: one node per plan running, waiting or paused and per plan that ended in the last
//   day, with its title, the issue it is for and its state; its progress by status; its running
//   steps with the peers they run on; when it started, or ended and how; and its waits;
// - `arrows`: an arrow from a plan to each plan that waits for its issue, in wait order, saying
//   what it waits for as the plan's card in Tasks words it; two for a plan that waits for two
//   issues; the chains they make; and two plans that wait for each other;
// - `holds`: a wait no plan will meet is a node of its own with an arrow to each plan it holds,
//   flagged as holding their chain: an open issue no plan works on (its plan failed, was
//   cancelled, or ended while it stayed open, or the plans on its number work in another
//   repository), one closed as not planned, a plan that failed or was cancelled; a wait on a
//   resumed plan comes from its resume, one the agent says a running plan works on from that
//   plan; a met wait keeps its arrow and a dropped one has none;
// - `peers`: each peer with the plan steps it runs now and its free slots.
// - `offline`: a peer on standby, and a squad's member that isn't connected, is offline (#2332),
//   never paused, and a peer whose machine is at its task budget is full, in the graph and on
//   their cards, in words, in their names and in the legend;
// - `inplace`: drawn again with only its counts or statuses moved on, the view changes them in
//   place, every element of its drawing kept (#2332).
// The view's sections:
// - `cards`: a card per plan and one for the wait no plan will meet, each plan's with its id,
//   title and issue, its status with when it started or when and how it ended (an ended plan's
//   card dimmed), its progress strip and its steps counted by status in words (never a status's
//   key), and its running steps each naming its peer;
// - `labels`: an arrow per wait, in wait order, each ending at its label, the line of the card
//   it goes to that says what that plan waits for; a met wait's arrow, and none for a dropped one;
// - `flagged`: each wait no plan will meet on a card of its own, flagged as holding its chain,
//   with its arrows to the plans it holds, which say what holds them;
// - `row`: a row of the squad's peers over the plans, each with the plan steps it runs now and
//   its free slots;
// - `places`: chains read left to right and wrap like the plan view's rows, and independent
//   plans sit side by side;
// - `sizes`: at 760, 1440 and 1920 px, as the plan view's cases do: at 100%, no text under 12 px,
//   nothing overlapping, every arrow through the gaps only, and screen reader names on the cards
//   and the arrows as in the plan view;
// - `keys`: Tab through the cards in order, the arrow keys along the arrows, zoom never under
//   100%, and focus kept as the view is drawn again.
// The page's sections, with app.js's own Tasks pane (its plans' cards and their buttons), the
// Plans button and the dialogs of ui/index.html, wired as app.js's init wires them, the agent's
// answers to the page's requests played by a fake api:
// - `open`: the Plans button in the Tasks pane's header opens the Plans view in its dialog, as
//   View graph opens a plan's view; a plan's card opens that plan's view over it, the focus back
//   on the card as it closes;
// - `pause`: each plan's card offers Pause plan or Resume plan, and Start now, as its card in
//   Tasks offers them, and pausing and resuming send the requests its card in Tasks sends;
// - `start`: Start now asks first, naming what the plan waits for, then sends DELETE
//   /api/plans/{id}/waits, and sends nothing when declined;
// - `live`: a new state (a task, a peer) draws the cards again, as the plan cards in Tasks are,
//   with no request or timer of the view's own;
// - `reach`: the cards and their buttons are reached by keyboard and named as the plan view's
//   are, and the buttons read at 760, 1440 and 1920 px.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const SCRIPTS = [
  "plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js", "plan-family.js", "plan-priority.js",
  "plans-graph.js", "plans-view.js", "menu.js",
];
// The view says when a plan started or ended with app.js's stamp().
const sandbox = loadApp({ document, Node, console });
for (const file of SCRIPTS) vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
const P = vm.runInContext("plansGraph", sandbox);
const V = vm.runInContext("plansView", sandbox);
const L = vm.runInContext("planLayout", sandbox);
const G = vm.runInContext("planGraph", sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));

/// 22:13 PT on 2026-12-07, and the time `minutes` before it.
const NOW = Date.UTC(2026, 11, 8, 6, 13);
const ago = (minutes) => NOW - minutes * 60_000;
const ref = (number) => ({ number, url: `https://github.com/mcbelton/proofkin/issues/${number}` });

/// A wait: line on an open issue as the agent shows it (plan_run.waits), with the plan running
/// here that it says works on it (`by`), if any.
const onIssue = (wait, title, by = null) => ({
  wait, state: "waiting", text: `Waiting for ${wait} (${title}) to merge`, open: true,
  ...(by ? { by: { plan: by, title, steps: 2, done: 0, failed: 0 } } : {}),
});

/// What a running step's task says: the peer it runs on (its target and its card), since
/// when and what it is doing.
const runs = (peer, minutes, text) => ({
  target: `${peer}:proofkin`, card: { peer, started_ms: ago(minutes) }, progress: { phase: "running", text },
});

/// Plan `id`'s steps' tasks as GET /api/state gives them: `steps` ([name, status, more]) in plan
/// order, each after the one before; the issue its steps name (issue=) and its run's issue
/// (`record`); what it is about (`title`, none: its steps don't say); when it started and ended
/// (minutes ago); its wait: lines (also on its cards, those that hold it); who paused it; and,
/// once it ended, its saved run.
function plan(id, { title = null, issue = null, record = null, steps, waits = [], started = 60, ended = null, paused = null }) {
  const run = {
    ...(title ? { title } : {}), started_ms: ago(started),
    ...(ended != null ? { ended_ms: ago(ended) } : {}), ...(waits.length ? { waits } : {}),
  };
  const holding = waits.filter((w) => w.state === "waiting" || w.state === "blocked")
    .map((w) => ({ wait: w.wait, text: w.text, ...(w.state === "blocked" ? { blocked: true } : {}) }));
  const pauses = { ...(paused ? { plan: paused } : {}), ...(holding.length ? { waits: holding } : {}) };
  return steps.map(([step, status, extra = {}], i) => ({
    id: id * 10 + i, plan: id, step, status, provider: "copilot", target: "belton-devbox:proofkin",
    prompt: `${step[0].toUpperCase()}${step.slice(1)} it.`, started_ms: ago(started), after: i ? [steps[i - 1][0]] : [],
    ...(["waiting", "running"].includes(status) ? {} : { finished_ms: ago(ended ?? 1) }),
    ...(ended != null ? { run: `r${id}` } : {}),
    ...(issue ? { issue: ref(issue), shape: { named_issue: true } } : {}),
    ...(record ? { plan_issue: ref(record) } : {}),
    ...(Object.keys(pauses).length ? { paused: pauses } : {}),
    plan_run: run,
    ...extra,
  }));
}

const pr = (state = null) => ({ pull_request: true, ...(state ? { card: { pull: { state } } } : {}) });

/// The boss's state at 22:13: 4 plans running, 8 held by their wait: lines in two chains and a
/// side plan, plan 700 whose pull request waits for CI, plans 761 and 762 held by #1053, which
/// plan 640 worked on and merged 3 hours ago while #1053 stayed open, and plan 600, which ended
/// two days ago. Its peers: two on one machine running all four running steps, two idle.
function evening() {
  const tasks = [
    ...plan(600, { title: "Old plan", issue: 1000, started: 3000, ended: 2900, steps: [["fix", "done"]] }),
    ...plan(640, { issue: 1053, record: 1601, started: 300, ended: 180, steps: [["hold", "done"], ["ship", "done", pr("merged")]] }),
    // Chain 1: 752 → 644 → 659 → 677.
    ...plan(752, { title: "Plan cards", issue: 1399, record: 1602, started: 50, steps: [
      ["design", "done", { card: { peer: "belton-devbox" } }],
      ["impl", "running", runs("belton-devbox", 14, "editing ui/plan-cards.js")],
      ["ship", "waiting", pr()],
    ] }),
    ...plan(644, { title: "Plan table", issue: 1400, record: 1603, steps: [["table", "waiting"], ["ship", "waiting", pr()]],
      waits: [onIssue("#1399", "Plan cards", 752)] }),
    ...plan(659, { title: "Plan timeline", issue: 1397, steps: [["timeline", "waiting"]], waits: [onIssue("#1400", "Plan table", 644)] }),
    ...plan(677, { title: "Plan tree", issue: 1395, steps: [["tree", "waiting"]], waits: [onIssue("#1397", "Plan timeline", 659)] }),
    // Chain 2: 634 → 743 → 668 (which waits for #1397 of chain 1 too) → 689 → 698.
    ...plan(634, { title: "Plan layout", issue: 1394, started: 40, steps: [["layout", "running", runs("belton-devbox2", 25, "running check test")]] }),
    ...plan(743, { title: "Plan view data", issue: 1402, steps: [["data", "waiting"]], waits: [onIssue("#1394", "Plan layout", 634)] }),
    ...plan(668, { title: "Plan graph", issue: 1401, steps: [["graph", "waiting"], ["ship", "waiting", pr()]],
      waits: [onIssue("#1402", "Plan view data", 743), onIssue("#1397", "Plan timeline", 659)] }),
    ...plan(689, { title: "Plan summary", issue: 1398, steps: [["summary", "waiting"]], waits: [onIssue("#1401", "Plan graph", 668)] }),
    ...plan(698, { title: "Plan view places", issue: 1396, steps: [["places", "waiting"]], waits: [onIssue("#1398", "Plan summary", 689)] }),
    // A plan whose pull request only waits for CI: it runs, though no step of it does now.
    ...plan(700, { title: "Merge queue", record: 1093, started: 90, steps: [
      ["queue", "done"],
      ["ship", "running", { ...pr("open"), target: "belton-devbox-office:proofkin", card: { peer: "belton-devbox-office", pull: { state: "open", ci: "pending" } },
        progress: { phase: "pull_request", waiting: "github", ci: "pending", text: "waiting for CI on #1501" } }],
    ] }),
    // Side plans: 718 → 730, which its owner paused, and 724, whose steps don't say what it is
    // about, nor where its running step runs but in its target, as an older agent's.
    ...plan(718, { title: "Get plan", issue: 1475, started: 30, steps: [["get", "running", runs("belton-devbox", 9, "the model is working")]] }),
    ...plan(730, { title: "State lines", issue: 1477, steps: [["lines", "waiting"]], waits: [onIssue("#1475", "Get plan", 718)],
      paused: { by: "belton", at_ms: ago(5) } }),
    ...plan(724, { issue: 1482, started: 35, steps: [
      ["checks", "running", {
        target: "belton-devbox2:proofkin", started_ms: ago(33), progress: { phase: "checking", text: "running check claims" },
        prompt: "Run the team's checks on the final work.\nThen report.",
      }],
      ["ship", "waiting", pr()],
    ] }),
    // Held by #1053, which no plan works on any more.
    ...plan(761, { title: "Clear tasks", issue: 1060, started: 15, steps: [["clear", "waiting"]], waits: [onIssue("#1053", "Merge holds")] }),
    ...plan(762, { title: "Clear tasks docs", issue: 1061, started: 15, steps: [["docs", "waiting"]], waits: [onIssue("#1060", "Clear tasks", 761)] }),
  ];
  const peer = (id, name, machine, load, more = {}) => ({ id, name, capabilities: ["copilot"], machine: { id: machine }, load, ...more });
  return {
    tasks,
    runLinks: [],
    // Plan 640's saved run says what it was about; its steps don't.
    runs: [{ id: "r640", title: "Merge holds", plan: 640 }, { id: "r600", title: "Old plan", plan: 600 }],
    peers: [
      peer("p1", "belton-devbox", "m1", { running: 2, queued: 0, slots: 4 }),
      peer("p2", "belton-devbox2", "m1", { running: 2, queued: 1, slots: 4 }),
      peer("p3", "belton-devbox-office", "m2", { running: 0, queued: 0, slots: 4 }),
      peer("p4", "belton-devbox-office2", "m3", { running: 0, queued: 0, slots: 2 }, { paused: true }),
      // An older peer says nothing of its load.
      peer("p5", "old-peer", "m4", null),
    ],
  };
}

/// The boss's state at 22:13 as its plans' work waits for room (#1839). belton-devbox starts its
/// queue by rank: next plan 801's urgent step, plan 809's step moved up to high for waiting long,
/// then at normal plan 802's, a task that isn't a plan's, plan 803's and plan 808's. old-peer, an
/// older release, starts its queue first in, first out: plan 806's step. The boss's line for
/// #devs holds plan 804's step moved up to high, plans 807's and 814's at normal, and low plan
/// 805's. Plans 811 and 812 wait to start at normal, and plan 813 alone at high.
function queued() {
  const atPeer = (peer) => ({
    target: `${peer}:proofkin`, progress: { phase: "queued", text: `waiting for a free slot on ${peer}` },
  });
  const inLine = (place, priority, raised = false) => ({
    target: "#devs:proofkin", squad: "devs",
    progress: { phase: "queued", waiting: "other", text: `waiting for its turn: in line for #devs` },
    card: { line: { place, of: "#devs", priority, ...(raised ? { raised: true } : {}) } },
  });
  /// Plan `id`'s tasks at `priority`, as the agent says it (it leaves out normal).
  const at = (priority, tasks) => tasks.map((t) => ({ ...t, plan_run: { ...t.plan_run, priority } }));
  const one = (id, title, step, status, more, waits = []) => plan(id, { title, issue: 2000 + id, steps: [[step, status, more]], waits });
  const entry = (task, place, planId, step, priority = null) => ({
    task_id: task, place, origin: { run: `20261207-r${planId}`, plan: planId, step },
    rank: priority ? { priority, place: 1000 + place } : { place: 1000 + place },
  });
  return {
    tasks: [
      ...at("urgent", one(801, "Fix sign-in", "fix", "running", atPeer("belton-devbox"))),
      ...one(809, "Speed up tests", "perf", "running", atPeer("belton-devbox")),
      ...one(802, "Docs", "docs", "running", atPeer("belton-devbox")),
      ...one(803, "Lint", "lint", "running", atPeer("belton-devbox")),
      ...one(808, "Style", "style", "running", atPeer("belton-devbox")),
      ...one(806, "Old work", "old", "running", atPeer("old-peer")),
      ...one(804, "Check", "check", "waiting", inLine(1, "high", true)),
      ...one(807, "Build", "build", "waiting", inLine(2, "normal")),
      ...one(814, "Wire", "wire", "waiting", inLine(3, "normal")),
      ...at("low", one(805, "Tidy", "tidy", "waiting", inLine(4, "low"))),
      ...one(811, "Next A", "a", "waiting", {}, [onIssue("#2911", "Elsewhere")]),
      ...one(812, "Next B", "b", "waiting", {}, [onIssue("#2912", "Elsewhere")]),
      ...at("high", one(813, "Hotfix", "h", "waiting", {}, [onIssue("#2913", "Elsewhere")])),
    ],
    runLinks: [],
    runs: [],
    peers: [
      {
        id: "p1", name: "belton-devbox", capabilities: ["copilot"], machine: { id: "m1" }, load: { running: 4, queued: 6, slots: 4 },
        queue: { peer: "belton-devbox", ranked: true, queued: 6, tasks: [
          entry(11, 1, 801, "fix", "urgent"), entry(19, 2, 809, "perf", "high"), entry(12, 3, 802, "docs"),
          { task_id: 40, place: 4, origin: { task: 42 }, rank: {} }, entry(13, 5, 803, "lint"), entry(18, 6, 808, "style"),
        ] },
      },
      {
        id: "p5", name: "old-peer", capabilities: ["copilot"], machine: { id: "m4" }, load: null,
        queue: { peer: "old-peer", ranked: false, queued: 0, tasks: [entry(16, 1, 806, "old")] },
      },
    ],
  };
}

const graphOf = (state) => plain(P.of(state, { now: NOW }));
const planNodes = (graph) => graph.nodes.filter((n) => n.type === "plan");
const nodeOf = (graph, id) => graph.nodes.find((n) => n.key === `plan:${id}`);

function plansCases() {
  // The page loads it after the scripts it reads plans with.
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const loaded = (file) => index.indexOf(`<script src="/${file}?v={{version}}" defer></script>`);
  for (const file of ["plan-graph.js", "plan-family.js", "plan-priority.js"]) {
    assert.ok(loaded(file) > 0 && loaded(file) < loaded("plans-graph.js"), `plans-graph.js loads after ${file}`);
  }

  const graph = graphOf(evening());
  // One node per plan running, waiting or paused, and per plan that ended in the last day:
  // not plan 600, which ended two days ago.
  const ids = planNodes(graph).map((n) => n.id);
  assert.deepEqual([...ids].sort((a, b) => a - b), [634, 640, 644, 659, 668, 677, 689, 698, 700, 718, 724, 730, 743, 752, 761, 762]);
  assert.equal(new Set(ids).size, ids.length, "one node per plan");
  assert.deepEqual(planNodes(graph).map((n) => n.key), ids.map((id) => `plan:${id}`));

  // Its title, the issue it is for (the one its steps name, else its run's) and its state.
  const said = (id) => {
    const n = nodeOf(graph, id);
    return [n.title, n.issue?.number ?? null, n.state, n.live];
  };
  assert.deepEqual(said(752), ["Plan cards", 1399, "running", true]);
  assert.deepEqual(said(644), ["Plan table", 1400, "waiting", true]);
  assert.deepEqual(said(730), ["State lines", 1477, "paused", true]);
  assert.deepEqual(nodeOf(graph, 730).paused, { by: "belton", at_ms: ago(5) });
  assert.deepEqual(said(700), ["Merge queue", 1093, "running", true], "a plan with no issue of its own is for its run's");
  assert.equal(nodeOf(graph, 700).issue.url, "https://github.com/mcbelton/proofkin/issues/1093");
  assert.deepEqual(said(640), ["Merge holds", 1053, "ended", false], "an ended plan is named as its saved run is");
  assert.deepEqual(said(724), ["Run the team's checks on the final work.", 1482, "running", true],
    "a plan nothing names is named by its first step's first line");

  // Its progress, by status as its cards in the plan view show them: a step whose pull request
  // only waits for CI is waiting.
  const progress = (id) => {
    const n = nodeOf(graph, id);
    return [n.total, n.counts.map((c) => `${c.count} ${c.status}`), n.steps.map((s) => `${s.step}:${s.status}`)];
  };
  assert.deepEqual(progress(752), [3, ["1 running", "1 waiting", "1 done"], ["design:done", "impl:running", "ship:waiting"]]);
  assert.deepEqual(progress(668), [2, ["2 waiting"], ["graph:waiting", "ship:waiting"]]);
  assert.deepEqual(progress(700), [2, ["1 waiting", "1 done"], ["queue:done", "ship:waiting"]]);
  assert.deepEqual(progress(640), [2, ["2 done"], ["hold:done", "ship:done"]]);
  assert.deepEqual(nodeOf(graph, 752).steps.map((s) => s.task), [7520, 7521, 7522], "each segment goes to its step's task");

  // Its running steps, each with the peer it runs on, since when and what it is doing.
  const running = (id) => nodeOf(graph, id).running.map((r) => [r.step, r.peer, r.since, r.doing]);
  assert.deepEqual(running(752), [["impl", "belton-devbox", ago(14), "editing ui/plan-cards.js"]]);
  assert.deepEqual(running(634), [["layout", "belton-devbox2", ago(25), "running check test"]]);
  assert.deepEqual(running(718), [["get", "belton-devbox", ago(9), "the model is working"]]);
  assert.deepEqual(running(724), [["checks", "belton-devbox2", ago(33), "running check claims"]]);
  assert.deepEqual(running(700), [], "a pull request that waits for CI runs nowhere");
  assert.deepEqual(running(644), []);
  assert.equal(nodeOf(graph, 752).running[0].task, 7521);

  // When it started, or when it ended and how.
  const when = (id) => {
    const n = nodeOf(graph, id);
    return [n.startedMs, n.endedMs, n.ended];
  };
  assert.deepEqual(when(752), [ago(50), null, null]);
  assert.deepEqual(when(640), [ago(300), ago(180), { how: "merged", resumedIn: null }]);

  // Its waits, in its order, with what each waits for in words; the ones that still hold it
  // are what Start now drops.
  const waits = (id) => nodeOf(graph, id).waits.map((w) => [w.wait, w.state, w.label]);
  assert.deepEqual(waits(668), [["#1402", "waiting", "#1402 to merge"], ["#1397", "waiting", "#1397 to merge"]]);
  assert.deepEqual(nodeOf(graph, 668).holding, ["#1402", "#1397"]);
  assert.equal(nodeOf(graph, 668).waits[0].text, "Waiting for #1402 (Plan view data) to merge", "as its card says it");
  assert.deepEqual([nodeOf(graph, 752).waits, nodeOf(graph, 752).holding], [[], []]);

  // A wait its card still shows that plan_run doesn't list (an older agent's) is read too.
  const older = evening();
  for (const t of older.tasks.filter((t) => t.plan === 644)) delete t.plan_run.waits;
  const held = nodeOf(graphOf(older), 644);
  assert.deepEqual(held.waits.map((w) => [w.wait, w.state, w.from]), [["#1399", "waiting", ["plan:752"]]]);
  assert.deepEqual(held.holding, ["#1399"]);
  assert.deepEqual(nodeOf(graph, 730).holding, ["#1475"], "a paused plan's waits still hold it");

  // A team run this agent leads for a peer's team step is named so.
  const team = plan(780, { started: 3, steps: [["dev", "running", { ...runs("belton-devbox-office", 2, "the model is working"), for_peer: "alice" }]] });
  for (const t of team) delete t.plan_run.title;
  const lead = graphOf({ tasks: team }).nodes[0];
  assert.deepEqual([lead.title, lead.lead, lead.state], ["Team run for alice's team step", "alice", "running"]);
}

function arrowsCases() {
  const graph = graphOf(evening());
  // An arrow from a plan to each plan that waits for its issue, chain by chain, each plan's in
  // the order of its waits: 668 waits for #1402 and #1397, so it gets two. Each says what its
  // plan waits for, as the plan's card in Tasks words it.
  const arrows = graph.arrows.map((a) => [a.from, a.to, a.label]);
  assert.deepEqual(arrows, [
    ["plan:634", "plan:743", "#1394 to merge"],
    ["plan:752", "plan:644", "#1399 to merge"],
    ["plan:644", "plan:659", "#1400 to merge"],
    ["plan:743", "plan:668", "#1402 to merge"],
    ["plan:659", "plan:668", "#1397 to merge"],
    ["plan:659", "plan:677", "#1397 to merge"],
    ["plan:668", "plan:689", "#1401 to merge"],
    ["plan:689", "plan:698", "#1398 to merge"],
    ["plan:718", "plan:730", "#1475 to merge"],
    ["wait:#1053", "plan:761", "#1053 to merge"],
    ["plan:761", "plan:762", "#1060 to merge"],
  ]);
  for (const a of graph.arrows) {
    assert.equal(a.state, "waiting", `${a.from} → ${a.to}`);
    assert.equal(a.flagged, a.from === "wait:#1053", `${a.from} → ${a.to}`);
    assert.equal(a.chain, graph.nodes.find((n) => n.key === a.to).chain);
  }
  assert.equal(graph.arrows[1].text, "Waiting for #1399 (Plan cards) to merge");

  // The plans joined by waits make a chain, each plan after those it waits for: the two chains
  // are one, as 668 waits for both; then the side plans, then #1053's, then the ended plan.
  assert.deepEqual(graph.chains, [
    ["plan:634", "plan:743", "plan:752", "plan:644", "plan:659", "plan:668", "plan:677", "plan:689", "plan:698"],
    ["plan:700"],
    ["plan:718", "plan:730"],
    ["plan:724"],
    ["wait:#1053", "plan:761", "plan:762"],
    ["plan:640"],
  ]);
  assert.deepEqual(graph.nodes.map((n) => n.key), graph.chains.flat());
  assert.deepEqual(graph.nodes.map((n) => n.chain), graph.chains.flatMap((keys, i) => keys.map(() => i)));
  // Each node names the nodes its arrows come from, in wait order, as the layout reads them.
  assert.deepEqual(nodeOf(graph, 668).after, ["plan:743", "plan:659"]);
  assert.deepEqual(nodeOf(graph, 668).waits.map((w) => w.from), [["plan:743"], ["plan:659"]]);
  assert.deepEqual([nodeOf(graph, 752).after, nodeOf(graph, 640).after], [[], []]);

  // Two plans that wait for each other's issues: the oldest goes first, and neither is lost.
  const ring = graphOf({ tasks: [
    ...plan(801, { title: "A", issue: 1801, steps: [["a", "waiting"]], waits: [onIssue("#1802", "B", 802)] }),
    ...plan(802, { title: "B", issue: 1802, steps: [["b", "waiting"]], waits: [onIssue("#1801", "A", 801)] }),
  ] });
  assert.deepEqual(ring.chains, [["plan:801", "plan:802"]]);
  assert.deepEqual(ring.arrows.map((a) => [a.from, a.to]), [["plan:802", "plan:801"], ["plan:801", "plan:802"]]);
}

/// Plans whose waits no plan will meet, and others whose waits a plan meets, as of NOW.
function stuck() {
  const blocked = (wait, text, more = {}) => ({ wait, state: "blocked", text, ...more });
  const tasks = [
    // Plan 650 failed an hour ago; plan 662 waits for it, and 671 for 662's issue.
    ...plan(650, { title: "Docs", issue: 1450, started: 90, ended: 60, steps: [["write", "done"], ["test", "failed"]] }),
    ...plan(662, { title: "Docs follow-up", issue: 1462, steps: [["follow", "waiting"]],
      waits: [blocked("plan 650", "Waiting for you: plan 650 (Docs) failed: step test failed")] }),
    ...plan(671, { title: "Docs index", issue: 1471, steps: [["index", "waiting"]], waits: [onIssue("#1462", "Docs follow-up", 662)] }),
    // #1455 was closed as not planned.
    ...plan(663, { title: "Old idea follow-up", issue: 1463, steps: [["idea", "waiting"]],
      waits: [blocked("#1455", "Waiting for you: #1455 (Old idea) was closed as not planned", { open: false })] }),
    // Plan 651 failed and plan 653 resumes it: plan 664 waits for 651, 672 for its issue.
    ...plan(651, { title: "Parser", issue: 1451, started: 180, ended: 120, steps: [["parse", "failed"]] }),
    ...plan(653, { title: "Parser", issue: 1451, started: 100, steps: [["parse", "running", { ...runs("belton-devbox", 20, "the model is working"), resumes: "r651" }]] }),
    ...plan(664, { title: "Parser docs", issue: 1464, steps: [["docs", "waiting"]], waits: [{
      wait: "plan 651", state: "waiting", text: "Waiting for plan 651, resumed as plan 653 (Parser), to finish and merge its pull requests",
      by: { plan: 653, title: "Parser", steps: 1, done: 0, failed: 0 },
    }] }),
    ...plan(672, { title: "Parser tests", issue: 1472, steps: [["tests", "waiting"]], waits: [onIssue("#1451", "Parser", 653)] }),
    // Plan 676 waits for plan 651 too, before the agent has looked at it.
    ...plan(676, { title: "Parser notes", issue: 1476, steps: [["notes", "waiting"]], waits: [{ wait: "plan 651", state: "waiting", text: "Waiting for plan 651" }] }),
    // The agent says plan 653 works on #1600 too, which none of its steps' tasks name; plan
    // 674 names #1451 with its repository, and 675 an issue of the same number in another.
    ...plan(673, { title: "Parser bench", issue: 1473, steps: [["bench", "waiting"]], waits: [onIssue("#1600", "Parser follow-up", 653)] }),
    ...plan(674, { title: "Parser fuzz", issue: 1474, steps: [["fuzz", "waiting"]], waits: [onIssue("mcbelton/proofkin#1451", "Parser")] }),
    ...plan(675, { title: "App parser", issue: 1475, steps: [["port", "waiting"]], waits: [onIssue("acme/app#1451", "Parser")] }),
    // Plan 655 was cancelled half an hour ago: the agent hasn't looked at 665's wait since.
    ...plan(655, { title: "Cache", issue: 1456, started: 60, ended: 30, steps: [["cache", "cancelled"]] }),
    ...plan(665, { title: "Cache docs", issue: 1465, steps: [["docs", "waiting"]], waits: [{
      wait: "plan 655", state: "waiting", text: "Waiting for plan 655 (Cache) to finish and merge its pull requests",
    }] }),
    // Plan 657 merged; 667 waited for its issue, and its owner started it without waiting for
    // plan 650.
    ...plan(657, { title: "Layout", issue: 1457, started: 50, ended: 20, steps: [["lay", "done"], ["ship", "done", pr("merged")]] }),
    ...plan(667, { title: "Layout docs", issue: 1467, started: 20, steps: [["docs", "running", runs("belton-devbox2", 10, "the model is working")]], waits: [
      { wait: "#1457", state: "met", text: "#1457 is done", open: false },
      { wait: "plan 650", state: "dropped", text: "Started without waiting for plan 650" },
    ] }),
    // Two plans wait for #1500, which GitHub hasn't been asked about yet, and no plan works on.
    ...plan(669, { title: "Notes", issue: 1469, steps: [["notes", "waiting"]], waits: [{ wait: "#1500", state: "waiting", text: "Waiting for #1500" }] }),
    ...plan(670, { title: "More notes", issue: 1470, steps: [["more", "waiting"]], waits: [{ wait: "#1500", state: "waiting", text: "Waiting for #1500" }] }),
    // Plan 678 waits for #1450, the issue of plan 650, which failed, and 679 for #1456, the issue
    // of plan 655, which was cancelled: both issues stay open, and no plan works on them now.
    ...plan(678, { title: "Docs site", issue: 1478, steps: [["site", "waiting"]], waits: [onIssue("#1450", "Docs")] }),
    ...plan(679, { title: "Cache stats", issue: 1479, steps: [["stats", "waiting"]], waits: [onIssue("#1456", "Cache")] }),
  ];
  return { tasks, runLinks: [], runs: [], peers: [] };
}

function holdsCases() {
  // #1053 stayed open after plan 640, which worked on it, merged: no plan works on it now. Its
  // wait is a node of its own with an arrow to plan 761, flagged as holding its chain: 761, and
  // 762, which waits for 761's issue.
  const evening_ = graphOf(evening());
  const hold = evening_.nodes.find((n) => n.key === "wait:#1053");
  assert.deepEqual(
    [hold.type, hold.wait, hold.why, hold.text, hold.open, hold.plans, hold.holds, hold.held, hold.flagged],
    ["hold", "#1053", "no-plan", "#1053: open, and no plan works on it", true, [640], [761], [761, 762], true],
  );
  assert.deepEqual(evening_.arrows.filter((a) => a.flagged).map((a) => [a.from, a.to, a.label]), [["wait:#1053", "plan:761", "#1053 to merge"]]);
  assert.deepEqual(nodeOf(evening_, 761).waits.map((w) => [w.wait, w.from, w.hold]), [["#1053", [], "wait:#1053"]]);
  assert.deepEqual(planNodes(evening_).filter((n) => n.heldBy.length).map((n) => [n.id, n.heldBy]),
    [[761, ["wait:#1053"]], [762, ["wait:#1053"]]], "only #1053's chain is held");
  assert.equal(evening_.nodes.filter((n) => n.type === "hold").length, 1, "the waits plans meet have no node");

  const graph = graphOf(stuck());
  const holds = graph.nodes.filter((n) => n.type === "hold").map((n) => [n.key, n.why, n.text, n.plans, n.holds, n.held, n.flagged]);
  assert.deepEqual(holds, [
    // A plan that failed, in the agent's words: it holds 662, and 671 through it.
    ["wait:plan 650", "blocked", "plan 650 (Docs) failed: step test failed", [650], [662], [662, 671], true],
    // An issue closed as not planned.
    ["wait:#1455", "blocked", "#1455 (Old idea) was closed as not planned", [], [663], [663], true],
    // A plan that was cancelled, before the agent says so.
    ["wait:plan 655", "cancelled", "plan 655: cancelled, and no run resumes it", [655], [665], [665], true],
    // An issue no plan works on, which GitHub hasn't said is open yet: one node for both plans.
    ["wait:#1500", "no-plan", "#1500: no plan works on it", [], [669, 670], [669, 670], true],
    // An issue of another repository than the plans' that work on its number.
    ["wait:acme/app#1451", "no-plan", "acme/app#1451: open, and no plan works on it", [], [675], [675], true],
    // An open issue whose plan failed, or was cancelled: flagged as one no plan works on, with
    // the plan that worked on it.
    ["wait:#1450", "no-plan", "#1450: open, and no plan works on it", [650], [678], [678], true],
    ["wait:#1456", "no-plan", "#1456: open, and no plan works on it", [655], [679], [679], true],
  ]);
  const into = (id) => graph.arrows.filter((a) => a.to === `plan:${id}`).map((a) => [a.from, a.label, a.state, a.flagged]);
  assert.deepEqual(into(662), [["wait:plan 650", "plan 650 to finish and merge its pull requests", "blocked", true]]);
  assert.deepEqual(into(671), [["plan:662", "#1462 to merge", "waiting", false]]);
  assert.deepEqual(nodeOf(graph, 671).heldBy, ["wait:plan 650"], "held through the plan it waits for");
  assert.deepEqual(into(665), [["wait:plan 655", "plan 655 to finish and merge its pull requests", "waiting", true]]);
  assert.deepEqual([into(669), into(670)].map((list) => list.map((a) => a[0])), [["wait:#1500"], ["wait:#1500"]]);
  assert.deepEqual([into(678), into(679)], [
    [["wait:#1450", "#1450 to merge", "waiting", true]],
    [["wait:#1456", "#1456 to merge", "waiting", true]],
  ], "not from the plan that failed or was cancelled");
  assert.deepEqual([nodeOf(graph, 678).heldBy, nodeOf(graph, 679).heldBy], [["wait:#1450"], ["wait:#1456"]]);

  // A plan that failed and was resumed goes on in its resume: a wait on it, or on its issue,
  // comes from the resume, and the plan ended resumed in it.
  assert.deepEqual(into(664), [["plan:653", "plan 651, resumed as plan 653, to finish and merge its pull requests", "waiting", false]]);
  assert.deepEqual(into(676), [["plan:653", "plan 651, resumed as plan 653, to finish and merge its pull requests", "waiting", false]]);
  assert.deepEqual(into(672), [["plan:653", "#1451 to merge", "waiting", false]]);
  assert.deepEqual(nodeOf(graph, 651).ended, { how: "resumed", resumedIn: 653 });
  assert.equal(nodeOf(graph, 653).resumes, 651);
  // The plan the agent says works on a wait counts when no plan's steps name its issue, and a
  // wait naming its issue's repository finds the plans that work on it there.
  assert.deepEqual(into(673), [["plan:653", "#1600 to merge", "waiting", false]]);
  assert.deepEqual(into(674), [["plan:653", "mcbelton/proofkin#1451 to merge", "waiting", false]]);
  assert.deepEqual(nodeOf(graph, 650).ended, { how: "failed", resumedIn: null });
  assert.deepEqual(nodeOf(graph, 655).ended, { how: "cancelled", resumedIn: null });

  // A met wait keeps its arrow from the plan that met it; a dropped one has none, and neither
  // holds the plan.
  assert.deepEqual(into(667), [["plan:657", "#1457 to merge", "met", false]]);
  assert.deepEqual(nodeOf(graph, 667).waits.map((w) => [w.wait, w.state, w.label, w.from, w.hold]), [
    ["#1457", "met", "#1457 to merge", ["plan:657"], null],
    ["plan 650", "dropped", "plan 650 to finish and merge its pull requests", [], null],
  ]);
  assert.deepEqual([nodeOf(graph, 667).holding, nodeOf(graph, 667).heldBy], [[], []]);
  assert.deepEqual(nodeOf(graph, 657).ended, { how: "merged", resumedIn: null });

  // The chains: those with a plan that hasn't ended first, a wait no plan will meet just before
  // the plans it holds; the ended plans after.
  assert.deepEqual(graph.chains, [
    ["plan:653", "plan:664", "plan:672", "plan:673", "plan:674", "plan:676"],
    ["plan:657", "plan:667"],
    ["wait:plan 650", "plan:662", "plan:671"],
    ["wait:#1455", "plan:663"],
    ["wait:plan 655", "plan:665"],
    ["wait:#1500", "plan:669", "plan:670"],
    ["wait:acme/app#1451", "plan:675"],
    ["wait:#1450", "plan:678"],
    ["wait:#1456", "plan:679"],
    ["plan:650"],
    ["plan:651"],
    ["plan:655"],
  ]);
}

function peersCases() {
  const graph = graphOf(evening());
  // Each peer with the plan steps it runs now and its free slots: the four running steps are
  // on belton-devbox and belton-devbox2, one machine; the office peers run none (a pull
  // request waiting for CI takes no slot).
  const peers = graph.peers.map((p) => [p.name, p.machine, p.steps.map((s) => `${s.plan}:${s.step}`), p.free, p.paused]);
  assert.deepEqual(peers, [
    ["belton-devbox", "m1", ["752:impl", "718:get"], 2, false],
    ["belton-devbox2", "m1", ["634:layout", "724:checks"], 2, false],
    ["belton-devbox-office", "m2", [], 4, false],
    ["belton-devbox-office2", "m3", [], 2, true],
    ["old-peer", "m4", [], null, false],
  ]);
  assert.deepEqual(graph.peers[1], {
    id: "p2", name: "belton-devbox2", machine: "m1",
    steps: [{ plan: 634, step: "layout", task: 6340 }, { plan: 724, step: "checks", task: 7240 }],
    slots: 4, running: 2, queued: 1, free: 2, paused: false, offline: null, full: null, queue: null,
  });
  assert.deepEqual([graph.peers[4].slots, graph.peers[4].running, graph.peers[4].queued], [null, null, null]);
  // The same steps name their peer on their plans' nodes.
  const onNodes = planNodes(graph).flatMap((n) => n.running.map((r) => `${r.peer}:${n.id}:${r.step}`)).sort();
  const onPeers = graph.peers.flatMap((p) => p.steps.map((s) => `${p.name}:${s.plan}:${s.step}`)).sort();
  assert.deepEqual(onPeers, onNodes);
  assert.equal(onNodes.length, 4);

  // A peer paused by its owner is paused too; one offline at your request (on standby) is
  // offline, not paused (#2332).
  const state = evening();
  state.peers[2].availability = { pause: "by_owner" };
  state.peers[3] = { ...state.peers[3], paused: false, availability: { standby: true, pause: "at_your_request" } };
  const now = graphOf(state).peers;
  assert.deepEqual(now.map((p) => [p.paused, p.offline]), [[false, null], [false, null], [true, null], [false, "yours"], [false, null]]);

  // No state yet: nothing to draw.
  assert.deepEqual(graphOf({}), { now: NOW, nodes: [], arrows: [], chains: [], peers: [] });
}

// ---------- the view (ui/plans-view.js) ----------

/// Text as it reads, each run of white space one space (stamp() can put a narrow one before PM).
const squash = (text) => String(text).replace(/\s+/g, " ").trim();
/// When `ms` was, as the view says it.
const when = (ms) => squash(sandbox.stamp(ms));

/// The Plans view of `state` as of NOW, drawn in a new box on the fake page `width` px wide: the
/// box, the graph, its layout (plain), a card by its key, what a card's lines of a role say (its
/// wrapped lines joined), and each of those lines.
function viewOf(state, width = 1440) {
  const box = new Element("div");
  box.clientWidth = width;
  document.body.append(box);
  const graph = graphOf(state);
  const laid = plain(V.show(box, graph));
  const card = (key) => box.querySelectorAll(".pv-node").find((g) => g.getAttribute("data-key") === key);
  const texts = (key, role) => card(key).querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent);
  return { box, graph, laid, card, texts, said: (key, role) => squash(texts(key, role).join(" ")) };
}

/// Points of an SVG path of straight lines ("M1 2 L3 4").
const pointsOf = (d) => [...d.matchAll(/[ML]([\d.]+) ([\d.]+)/g)].map((m) => ({ x: Number(m[1]), y: Number(m[2]) }));
const overlap = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
/// Whether straight line `s` ({ x, y, w, h }, across or down) goes through the inside of box `b`.
const crosses = (s, b) => (s.w === 0
  ? b.x < s.x && s.x < b.x + b.w && s.y < b.y + b.h && b.y < s.y + s.h
  : b.y < s.y && s.y < b.y + b.h && s.x < b.x + b.w && b.x < s.x + s.w);

/// The label arrow `a` of `laid` ends at: the words of the line of the card it goes to at its
/// end (all the lines of that line's role, joined), or null when it ends at none.
function labelOf(laid, a) {
  const t = laid.cards.find((c) => c.key === a.to);
  const end = a.points.at(-1);
  const at = t.lines.find((l) => !l.space && end.y > t.y + l.top && end.y < t.y + l.top + l.lineHeight);
  return at ? squash(t.lines.filter((l) => l.role === at.role).map((l) => l.text).join(" ")) : null;
}

function cardsCases() {
  // The page loads the view after the scripts it draws with.
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const loaded = (file) => index.indexOf(`<script src="/${file}?v={{version}}" defer></script>`);
  for (const file of ["plan-layout.js", "plan-graph.js", "plans-graph.js"]) {
    assert.ok(loaded(file) > 0 && loaded(file) < loaded("plans-view.js"), `plans-view.js loads after ${file}`);
  }

  const { box, graph, card, said } = viewOf(evening());
  // A card per plan running, waiting or paused and per plan that ended in the last day (not plan
  // 600), and one for the wait no plan will meet, chain by chain as the graph has them.
  const cards = box.querySelectorAll(".pv-node").filter((g) => g.getAttribute("data-kind") !== "peer");
  const keys = (list) => list.map((g) => g.getAttribute("data-key"));
  assert.deepEqual(keys(cards), graph.nodes.map((n) => n.key));
  const plans = cards.filter((g) => g.getAttribute("data-kind") === "plan");
  assert.deepEqual(keys(plans), planNodes(graph).map((n) => n.key));
  assert.equal(new Set(keys(plans)).size, 16, "one card per plan");
  assert.deepEqual(keys(cards.filter((g) => g.getAttribute("data-kind") === "wait")), ["wait:#1053"]);

  // Its id, title and issue, the issue a link that opens a new tab: a plan with no issue of its
  // own is for its run's, and one nothing names is named by its first step's first line.
  assert.deepEqual(["name", "title"].map((role) => said("plan:752", role)), ["plan 752", "Plan cards"]);
  const link = (key) => box.querySelectorAll(".pv-nodes a").find((a) => a.getAttribute("data-link-of") === key);
  assert.deepEqual(["href", "target", "rel", "aria-label"].map((k) => link("plan:752").getAttribute(k)), [
    "https://github.com/mcbelton/proofkin/issues/1399", "_blank", "noopener", "Plan 752's issue, #1399 (opens a new tab)",
  ]);
  assert.deepEqual([link("plan:752"), link("plan:700"), link("plan:640")].map((a) => squash(a.textContent)), ["Issue #1399", "Issue #1093", "Issue #1053"]);
  assert.equal(said("plan:724", "title"), "Run the team's checks on the final work.");

  // Its status, as a step's in the plan view, an icon, a stripe and words: when it started, or
  // when and how it ended.
  const status = (key) => [card(key).getAttribute("data-status"), card(key).querySelector(".pg-icon").getAttribute("data-status"), said(key, "status")];
  assert.deepEqual(status("plan:752"), ["running", "running", `Running · started ${when(ago(50))}`]);
  assert.deepEqual(status("plan:644"), ["waiting", "waiting", `Waiting · started ${when(ago(60))}`]);
  assert.deepEqual(status("plan:730"), ["paused", "paused", `Paused by belton · started ${when(ago(60))}`]);
  assert.deepEqual(status("plan:640"), ["done", "done", `Merged · ended ${when(ago(180))}`]);
  assert.ok(plans.every((g) => g.querySelector(".pg-bar")), "each has its status's stripe");
  // An ended plan's card is dimmed: on the inset color, its outline dashed, its words muted.
  assert.deepEqual(keys(cards.filter((g) => g.getAttribute("data-ended") === "true")), ["plan:640"]);
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.pv-node\[data-ended="true"\] \.pg-box \{[^}]*fill: var\(--surface-2\);[^}]*stroke-dasharray/);
  assert.match(css, /\.pv-svg \.pv-node\[data-ended="true"\] text \{[^}]*fill: var\(--muted\)/);

  // Its progress strip: a segment per step, in plan order, with its status as its card in the
  // plan view shows it (a pull request that only waits for CI is waiting), side by side across
  // the card; and its steps counted by status, in words.
  const strip = (key) => card(key).querySelectorAll(".pv-seg").map((r) => `${r.getAttribute("data-step")}:${r.getAttribute("data-status")}`);
  assert.deepEqual(strip("plan:752"), ["design:done", "impl:running", "ship:waiting"]);
  assert.deepEqual(strip("plan:700"), ["queue:done", "ship:waiting"]);
  assert.deepEqual(strip("plan:668"), ["graph:waiting", "ship:waiting"]);
  assert.deepEqual(strip("plan:640"), ["hold:done", "ship:done"]);
  assert.deepEqual(["plan:752", "plan:700", "plan:640"].map((key) => said(key, "counts")), [
    "3 steps: 1 running, 1 waiting, 1 done", "2 steps: 1 waiting, 1 done", "2 steps: 2 done",
  ]);
  // Each status in words, as every roll-up of statuses says it (#2620): never its key.
  {
    const asked = graphOf(evening());
    nodeOf(asked, 752).counts = [{ status: "needs_you", count: 1 }, { status: "lost_contact", count: 1 }, { status: "done", count: 1 }];
    const other = new Element("div");
    other.clientWidth = 1440;
    document.body.append(other);
    V.show(other, asked);
    const counts = other.querySelectorAll(".pv-node").find((g) => g.getAttribute("data-key") === "plan:752")
      .querySelectorAll('text[data-role="counts"]').map((t) => t.textContent).join(" ");
    assert.equal(squash(counts), "3 steps: 1 needs you, 1 lost contact, 1 done");
    other.remove();
  }
  for (const n of planNodes(graph)) {
    const g = card(n.key);
    const w = Number(g.querySelector(".pg-box").getAttribute("width"));
    const segs = g.querySelectorAll(".pv-seg").map((r) => Object.fromEntries(["x", "y", "width", "height"].map((k) => [k, Number(r.getAttribute(k))])));
    assert.equal(segs.length, n.total, `plan ${n.id}: a segment per step`);
    segs.forEach((s, i) => {
      assert.ok(s.x >= 16 && s.x + s.width <= w - 12 && s.width > 0 && s.height >= 8, `plan ${n.id}'s segment ${i} is in its card`);
      if (i) assert.ok(s.y === segs[0].y && s.x >= segs[i - 1].x + segs[i - 1].width, `plan ${n.id}'s segment ${i} is after the one before`);
    });
    assert.equal(g.querySelector(".pv-strip").getAttribute("aria-hidden"), "true", "its name says its steps in words");
  }

  // Its running steps, each naming the peer it runs on; a pull request that waits for CI runs
  // nowhere, and a waiting plan runs none.
  assert.deepEqual(["plan:752", "plan:634", "plan:718", "plan:724", "plan:700", "plan:644"].map((key) => said(key, "running")), [
    "impl: running on belton-devbox", "layout: running on belton-devbox2", "get: running on belton-devbox", "checks: running on belton-devbox2", "", "",
  ]);
  // Its card's name says it all to a screen reader, as a step's card does in the plan view: its
  // priority while it hasn't ended too (#1839).
  assert.equal(squash(card("plan:752").getAttribute("aria-label")),
    `Plan 752: Plan cards. For issue #1399. Running, started ${when(ago(50))}. Normal priority. 3 steps: 1 running, 1 waiting, 1 done. impl: running on belton-devbox`);
  assert.equal(squash(card("plan:640").getAttribute("aria-label")), `Plan 640: Merge holds. For issue #1053. Merged, ended ${when(ago(180))}. 2 steps: 2 done`);
  box.remove();
}

function labelsCases() {
  const { box, graph, laid, card, said } = viewOf(evening());
  // An arrow per wait, in wait order, as the graph has them: 668 waits for #1402 and #1397, so it
  // gets two. Each ends at its label: the line of the card it goes to that says what that plan
  // waits for, as its card in Tasks words it.
  const paths = box.querySelectorAll(".pv-edges path");
  assert.deepEqual(paths.map((p) => [p.getAttribute("data-from"), p.getAttribute("data-to"), p.getAttribute("data-wait")]),
    graph.arrows.map((a) => [a.from, a.to, a.wait]));
  assert.deepEqual(paths.map((p, i) => [p.getAttribute("data-from"), p.getAttribute("data-to"), labelOf(laid, laid.arrows[i])]), [
    ["plan:634", "plan:743", "Waits for #1394 to merge"],
    ["plan:752", "plan:644", "Waits for #1399 to merge"],
    ["plan:644", "plan:659", "Waits for #1400 to merge"],
    ["plan:743", "plan:668", "Waits for #1402 to merge"],
    ["plan:659", "plan:668", "Waits for #1397 to merge"],
    ["plan:659", "plan:677", "Waits for #1397 to merge"],
    ["plan:668", "plan:689", "Waits for #1401 to merge"],
    ["plan:689", "plan:698", "Waits for #1398 to merge"],
    ["plan:718", "plan:730", "Waits for #1475 to merge"],
    ["wait:#1053", "plan:761", "Waits for #1053 to merge"],
    ["plan:761", "plan:762", "Waits for #1060 to merge"],
  ]);
  laid.arrows.forEach((a, i) => {
    const [s, t] = [a.from, a.to].map((key) => laid.cards.find((c) => c.key === key));
    const [first, last] = [a.points[0], a.points.at(-1)];
    assert.equal(paths[i].getAttribute("d"), a.d);
    assert.ok(first.x === s.x + s.w && first.y > s.y && first.y < s.y + s.h, `${a.from} -> ${a.to} leaves its card's right side`);
    assert.ok(last.x === t.x && last.y > t.y && last.y < t.y + t.h, `${a.from} -> ${a.to} ends on its card's left side`);
    assert.equal(a.label, graph.arrows[i].label);
    assert.match(paths[i].getAttribute("marker-end"), a.from.startsWith("wait:") ? /-held\)$/ : /-wait\)$/, "with its arrowhead");
  });
  // 668's two arrows end at its two lines, in its wait order, one under the other.
  const [first, second] = laid.arrows.filter((a) => a.to === "plan:668").map((a) => a.points.at(-1).y);
  assert.ok(first < second, "in wait order down its card");
  assert.deepEqual(["wait-0", "wait-1"].map((role) => said("plan:668", role)), ["Waits for #1402 to merge", "Waits for #1397 to merge"]);
  box.remove();

  // A met wait keeps its arrow, dotted, to its line, which says it was met; a dropped one has
  // none, and its line says it wasn't waited for. A wait on a plan a later run resumed comes from
  // that run.
  const s = viewOf(stuck());
  const into = (key) => s.laid.arrows.filter((a) => a.to === key).map((a) => [a.from, labelOf(s.laid, a), a.state]);
  assert.deepEqual(into("plan:667"), [["plan:657", "Waits for #1457 to merge · done", "met"]]);
  assert.equal(s.said("plan:667", "wait-1"), "Waits for plan 650 to finish and merge its pull requests · not waited for");
  const met = s.box.querySelectorAll(".pv-edges path").find((p) => p.getAttribute("data-to") === "plan:667");
  assert.deepEqual([met.getAttribute("data-state"), /-met\)$/.test(met.getAttribute("marker-end"))], ["met", true]);
  assert.deepEqual(into("plan:664"), [["plan:653", "Waits for plan 651, resumed as plan 653, to finish and merge its pull requests", "waiting"]]);
  assert.deepEqual(into("plan:674"), [["plan:653", "Waits for mcbelton/proofkin#1451 to merge", "waiting"]]);
  assert.equal(s.said("plan:653", "resumes"), "Resumes plan 651");
  // The legend says what each arrow means.
  const legend = s.box.querySelector(".pg-legend").textContent;
  for (const words of ["Arrow: from a plan to a plan that waits for it", "Dotted arrow: a wait that was met", "Dashed arrow: from a wait no plan will meet"]) {
    assert.ok(legend.includes(words), `the legend says ${words}`);
  }
  s.box.remove();

  // A wait for an overlap that ended while the plan it was for goes on (#4172) says it is over,
  // not that the plan is done, and has no arrow, nor once that plan, or the one that waited,
  // has ended well.
  const why = "plan 701's pull request #5 merged; its remaining step `live` changes no files";
  const over = (first, second = { steps: [["docs", "running"]] }) => ({
    tasks: [
      ...plan(701, { title: "Parser", issue: 1501, started: 50, ...first }),
      ...plan(702, { title: "Parser docs", issue: 1502, started: 5, ...second, waits: [
        { wait: "plan 701", state: "met", text: `No longer waits for plan 701: ${why}`, why },
      ] }),
    ],
    runLinks: [], runs: [], peers: [],
  });
  for (const first of [
    { steps: [["fix", "done"], ["live", "waiting"]] },
    { ended: 1, steps: [["fix", "done"], ["live", "done"]] },
  ]) {
    const o = viewOf(over(first));
    assert.equal(o.said("plan:702", "wait-0"), "Waits for plan 701 to finish and merge its pull requests · wait over");
    assert.ok(squash(o.card("plan:702").getAttribute("aria-label")).includes("Waits for plan 701 to finish and merge its pull requests: wait over"));
    assert.deepEqual(o.laid.arrows, []);
    assert.equal(P.of(over(first), { now: NOW }).chains.length, 2, "a chain each");
    o.box.remove();
  }
  const ended = viewOf(over({ steps: [["fix", "done"], ["live", "waiting"]] }, { ended: 1, steps: [["docs", "done"]] }));
  assert.equal(ended.said("plan:702", "wait-0"), "Waited for plan 701 to finish and merge its pull requests · wait over");
  assert.deepEqual(ended.laid.arrows, []);
  ended.box.remove();
}

function flaggedCases() {
  const { box, card, said } = viewOf(evening());
  // #1053, which no plan works on since plan 640 merged while it stayed open, is a card of its
  // own, flagged as holding its chain: 761, and 762 after it.
  const hold = card("wait:#1053");
  assert.deepEqual(["data-kind", "data-flagged", "data-status"].map((k) => hold.getAttribute(k)), ["wait", "true", "held"]);
  assert.equal(hold.querySelector(".pg-icon").getAttribute("data-status"), "held", "with a flag");
  assert.deepEqual(["name", "title", "status", "worked"].map((role) => said("wait:#1053", role)), [
    "wait: #1053", "#1053: open, and no plan works on it", "Holds its chain: plans 761 and 762", "Plan 640 worked on it",
  ]);
  assert.equal(hold.getAttribute("aria-label"),
    "Wait no plan will meet: #1053. #1053: open, and no plan works on it. Holds its chain: plans 761 and 762. Plan 640 worked on it");
  assert.deepEqual(box.querySelectorAll(".pv-node").filter((g) => g.getAttribute("data-flagged")).map((g) => g.getAttribute("data-key")), ["wait:#1053"]);
  // Its arrow, dashed in the warning color, goes to the line of 761 that says it waits for #1053;
  // 761 and 762, after it, say what holds them.
  const flagged = box.querySelectorAll(".pv-edges path").filter((p) => p.getAttribute("data-flagged") === "true");
  assert.deepEqual(flagged.map((p) => [p.getAttribute("data-from"), p.getAttribute("data-to"), /-held\)$/.test(p.getAttribute("marker-end"))]), [
    ["wait:#1053", "plan:761", true],
  ]);
  assert.deepEqual(["plan:761", "plan:762"].map((key) => said(key, "held")), ["Held by wait: #1053", "Held by wait: #1053"]);
  assert.ok(card("plan:761").getAttribute("aria-label").includes("Waits for #1053 to merge, which no plan will meet. Held by wait: #1053"));
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.pv-node\[data-flagged="true"\] \.pg-box \{[^}]*stroke: var\(--warn\)/);
  assert.match(css, /\.pv-edge\[data-flagged\] \{[^}]*stroke: var\(--warn\);[^}]*stroke-dasharray/);
  const legend = box.querySelector(".pg-legend").textContent;
  assert.ok(legend.includes("Flag: a wait no plan will meet, holding its chain"));
  box.remove();

  // Each wait no plan will meet is a card of its own: a plan that failed or was cancelled, an
  // issue closed as not planned, one no plan works on (one card for the two plans it holds), one
  // of another repository than the plans' on its number, and an open issue whose plan failed or
  // was cancelled, flagged as one no plan works on; each flagged, with its arrows to the lines of
  // the plans it holds.
  const s = viewOf(stuck());
  const holds = s.box.querySelectorAll(".pv-node").filter((g) => g.getAttribute("data-flagged") === "true").map((g) => g.getAttribute("data-key"));
  assert.deepEqual(holds.map((key) => [key, ...["name", "title", "status"].map((role) => s.said(key, role))]), [
    ["wait:plan 650", "wait: plan 650", "plan 650 (Docs) failed: step test failed", "Holds its chain: plans 662 and 671"],
    ["wait:#1455", "wait: #1455", "#1455 (Old idea) was closed as not planned", "Holds its chain: plan 663"],
    ["wait:plan 655", "wait: plan 655", "plan 655: cancelled, and no run resumes it", "Holds its chain: plan 665"],
    ["wait:#1500", "wait: #1500", "#1500: no plan works on it", "Holds its chain: plans 669 and 670"],
    ["wait:acme/app#1451", "wait: acme/app#1451", "acme/app#1451: open, and no plan works on it", "Holds its chain: plan 675"],
    ["wait:#1450", "wait: #1450", "#1450: open, and no plan works on it", "Holds its chain: plan 678"],
    ["wait:#1456", "wait: #1456", "#1456: open, and no plan works on it", "Holds its chain: plan 679"],
  ]);
  // The cards of the issues whose plan failed or was cancelled name that plan, as #1053's does.
  assert.deepEqual(["wait:#1450", "wait:#1456"].map((key) => s.said(key, "worked")), ["Plan 650 worked on it", "Plan 655 worked on it"]);
  assert.equal(s.card("wait:#1450").getAttribute("aria-label"),
    "Wait no plan will meet: #1450. #1450: open, and no plan works on it. Holds its chain: plan 678. Plan 650 worked on it");
  assert.deepEqual(s.laid.arrows.filter((a) => a.flagged).map((a) => [a.from, a.to, labelOf(s.laid, a)]), [
    ["wait:plan 650", "plan:662", "Waits for plan 650 to finish and merge its pull requests · waits for you"],
    ["wait:#1455", "plan:663", "Waits for #1455 to merge · waits for you"],
    ["wait:plan 655", "plan:665", "Waits for plan 655 to finish and merge its pull requests"],
    ["wait:#1500", "plan:669", "Waits for #1500 to merge"],
    ["wait:#1500", "plan:670", "Waits for #1500 to merge"],
    ["wait:acme/app#1451", "plan:675", "Waits for acme/app#1451 to merge"],
    ["wait:#1450", "plan:678", "Waits for #1450 to merge"],
    ["wait:#1456", "plan:679", "Waits for #1456 to merge"],
  ]);
  // 671 is held through 662, which waits for the failed plan 650.
  assert.deepEqual(["plan:662", "plan:671"].map((key) => s.said(key, "held")), ["Held by wait: plan 650", "Held by wait: plan 650"]);
  assert.deepEqual(["plan:678", "plan:679"].map((key) => s.said(key, "held")), ["Held by wait: #1450", "Held by wait: #1456"]);
  s.box.remove();
}

async function rowCases() {
  const { box, laid, card, said, texts } = viewOf(evening());
  // A row of the squad's peers, in their order, each with its state, its free slots and the
  // plan steps it runs now; an older peer that says nothing of its load says its slots aren't
  // known.
  const peers = box.querySelectorAll(".pv-node").filter((g) => g.getAttribute("data-kind") === "peer").map((g) => g.getAttribute("data-key"));
  assert.deepEqual(peers.map((key) => [said(key, "name"), card(key).getAttribute("data-status"), said(key, "status"), said(key, "slots"), texts(key, "step")]), [
    ["belton-devbox", "running", "Runs 2 plan steps", "2 of 4 slots free", ["plan 752: impl", "plan 718: get"]],
    ["belton-devbox2", "running", "Runs 2 plan steps", "2 of 4 slots free · 1 queued", ["plan 634: layout", "plan 724: checks"]],
    ["belton-devbox-office", "idle", "Runs no plan step", "4 of 4 slots free", []],
    ["belton-devbox-office2", "paused", "Paused", "2 of 2 slots free", []],
    ["old-peer", "idle", "Runs no plan step", "Its free slots aren't known", []],
  ]);
  assert.equal(card("peer:belton-devbox").getAttribute("aria-label"),
    "Peer belton-devbox. Runs 2 plan steps: step impl of plan 752 and step get of plan 718. 2 of 4 slots free");
  // Side by side over the plans, under its heading: one row at 1440 px, in the peers' order.
  assert.deepEqual(laid.heads.map((l) => l.text), ["Peers", "Plans"]);
  assert.ok(laid.peers.every((p, i) => p.y === laid.peers[0].y && (!i || p.x > laid.peers[i - 1].x)), "in one row, left to right");
  const lowest = Math.max(...laid.peers.map((p) => p.y + p.h));
  assert.ok(laid.heads[0].top < laid.peers[0].y && lowest < laid.heads[1].top, "the peers under their heading, over the plans'");
  assert.ok(laid.cards.every((c) => c.y > laid.heads[1].top + laid.heads[1].lineHeight), "the plans under theirs");

  // Hovering a plan lights up the peer its running step runs on, with the plans its arrows join;
  // focusing a peer lights up the plans it runs steps of.
  const lit = () => Object.fromEntries(box.querySelectorAll(".pv-node").filter((g) => g.getAttribute("data-lit")).map((g) => [g.getAttribute("data-key"), g.getAttribute("data-lit")]));
  await fire(card("plan:752"), "pointerenter");
  assert.deepEqual(lit(), { "peer:belton-devbox": "near", "plan:752": "self", "plan:644": "near" });
  assert.equal(box.querySelector(".pv-svg").getAttribute("data-tracing"), "true");
  assert.deepEqual(box.querySelectorAll(".pv-edges path").filter((p) => p.getAttribute("data-lit")).map((p) => p.getAttribute("data-to")), ["plan:644"]);
  await fire(card("plan:752"), "pointerleave");
  assert.deepEqual(lit(), {});
  await fire(card("peer:belton-devbox2"), "focus");
  assert.deepEqual(lit(), { "peer:belton-devbox2": "self", "plan:634": "near", "plan:724": "near" });
  await fire(card("peer:belton-devbox2"), "blur");
  assert.deepEqual(lit(), {});
  box.remove();

  // At 760 px the row wraps like text: three peers, then two.
  const narrow = viewOf(evening(), 760);
  assert.deepEqual(narrow.laid.peers.map((p) => [p.row, p.slot]), [[0, 0], [0, 1], [0, 2], [1, 0], [1, 1]]);
  narrow.box.remove();
}

/// evening(), but its peers as issue #2332 found them: belton-devbox-office on standby (its
/// owner's), belton-devbox-office2 offline at your request, and the machine belton-devbox and
/// belton-devbox2 share at its task budget of 4 by belton-devbox's report, while
/// belton-devbox2's lags at 3; old-peer's machine has no budget. The squads list two members
/// that aren't connected: w-ai2 (in #any and #devs, on the allowlist) and w-mac, which plan
/// 718's step still runs on.
function away() {
  const s = evening();
  const at = (name) => s.peers.find((p) => p.name === name);
  at("belton-devbox").machine = { id: "m1", tasks_running: 4, task_budget: 4 };
  at("belton-devbox2").machine = { id: "m1", tasks_running: 3, task_budget: 4 };
  at("belton-devbox-office").availability = { standby: true };
  Object.assign(at("belton-devbox-office2"), { paused: false, availability: { standby: true, pause: "at_your_request" } });
  at("old-peer").machine = { id: "m4", tasks_running: 2 };
  for (const t of s.tasks.filter((t) => t.plan === 718)) Object.assign(t, runs("w-mac", 9, "the model is working"));
  const member = (name, online) => ({ name, online });
  s.squads = [
    { name: "any", built_in: true, members: [...s.peers.map((p) => member(p.name, true)), member("w-ai2", false), member("w-mac", false)] },
    { name: "devs", members: [member("w-ai2", false), member("belton-devbox2", true)] },
  ];
  s.trusted = [{ id: "t-ai2", name: "w-ai2", connected: false }];
  return s;
}

async function offlineCases() {
  // A peer on standby is offline, whose (#2332): its owner's, or yours; never paused then. The
  // squads' members that aren't connected follow the connected peers, each once, offline, with
  // the plan steps still said to run on them. A machine at its task budget is full, by its
  // peer's report or by another's on it (belton-devbox2's lags): no free slot on either peer.
  const graph = graphOf(away());
  assert.deepEqual(graph.peers.map((p) => [p.name, p.offline, p.paused, p.free, p.full, p.steps.map((s) => `${s.plan}:${s.step}`)]), [
    ["belton-devbox", null, false, 0, { running: 4, budget: 4 }, ["752:impl"]],
    ["belton-devbox2", null, false, 0, { running: 4, budget: 4 }, ["634:layout", "724:checks"]],
    ["belton-devbox-office", "standby", false, 4, null, []],
    ["belton-devbox-office2", "yours", false, 2, null, []],
    ["old-peer", null, false, null, null, []],
    ["w-ai2", "disconnected", false, null, null, []],
    ["w-mac", "disconnected", false, null, null, ["718:get"]],
  ]);
  assert.deepEqual(graph.peers.slice(5).map((p) => [p.id, p.machine, p.slots, p.running, p.queued, p.queue]),
    [["t-ai2", null, null, null, null, null], [null, null, null, null, null, null]]);
  // Under its budget, a machine isn't full: each peer's own slots say what is free.
  const under = away();
  under.peers[0].machine.tasks_running = 3;
  assert.deepEqual(graphOf(under).peers.slice(0, 2).map((p) => [p.full, p.free]), [[null, 2], [null, 2]]);

  // Their cards say so, in words beside their icons: offline (a power sign, the card outlined
  // dashed), at your request, with a step still on it, and why it takes no work; full, its
  // stripe in the warning color.
  const { box, laid, card, said, texts } = viewOf(away());
  const peers = laid.peers.map((p) => p.key);
  assert.deepEqual(peers.map((key) => [
    texts(key, "name").join(""), card(key).getAttribute("data-status"), card(key).querySelector(".pg-icon").getAttribute("data-status"),
    card(key).getAttribute("data-full"), said(key, "status"), said(key, "slots"), texts(key, "step"),
  ]), [
    ["belton-devbox", "running", "running", "true", "Runs 1 plan step", "Full: its machine is at its task budget (4 of 4 tasks)", ["plan 752: impl"]],
    ["belton-devbox2", "running", "running", "true", "Runs 2 plan steps", "Full: its machine is at its task budget (4 of 4 tasks) · 1 queued",
      ["plan 634: layout", "plan 724: checks"]],
    ["belton-devbox-office", "offline", "offline", null, "Offline", "Takes no work while offline", []],
    ["belton-devbox-office2", "offline", "offline", null, "Offline at your request", "Takes no work while offline", []],
    ["old-peer", "idle", "idle", null, "Runs no plan step", "Its free slots aren't known", []],
    ["w-ai2", "offline", "offline", null, "Offline", "Not connected", []],
    ["w-mac", "offline", "offline", null, "Offline · 1 plan step on it", "Not connected", ["plan 718: get"]],
  ]);
  // Named for screen readers as they read.
  assert.deepEqual(["belton-devbox", "belton-devbox-office2", "w-mac"].map((name) => card(`peer:${name}`).getAttribute("aria-label")), [
    "Peer belton-devbox. Runs 1 plan step: step impl of plan 752. Full: its machine is at its task budget (4 of 4 tasks)",
    "Peer belton-devbox-office2. Offline at your request. Takes no work while offline",
    "Peer w-mac. Offline, 1 plan step on it: step get of plan 718. Not connected",
  ]);
  // Hovering plan 718 lights up the member its step is still on.
  await fire(card("plan:718"), "pointerenter");
  assert.equal(card("peer:w-mac").getAttribute("data-lit"), "near");
  await fire(card("plan:718"), "pointerleave");
  const legend = box.querySelectorAll(".pg-legend li");
  const item = (start) => legend.find((li) => li.textContent.startsWith(start));
  assert.equal(item("Offline:").textContent, "Offline: a peer on standby, or a member of your squads that isn't connected; it takes no work");
  assert.equal(item("Offline:").querySelector(".pg-icon").getAttribute("data-status"), "offline");
  assert.equal(item("Full:").textContent,
    "Full: a peer whose machine runs as many tasks as its task budget allows, so no more start there for now");
  assert.ok(item("Full:").querySelector(".pv-full-swatch"));
  box.remove();
  // None of them overlaps, cuts its words or reads under 12 px, at any width; with no one away
  // or full, the legend says nothing of it.
  for (const width of [760, 1440, 1920]) {
    const view = viewOf(away(), width);
    readable(view.box, view.laid, width, `the peers away at ${width} px`);
    view.box.remove();
  }
  const usual = viewOf(evening());
  assert.ok(!usual.box.querySelectorAll(".pg-legend li").some((li) => /^(Offline|Full):/.test(li.textContent)));
  usual.box.remove();

  // The CSS draws what the words say: an offline peer's card outlined dashed with its stripe
  // muted, a full one's stripe in the warning color, as is its swatch.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.pv-node\[data-kind="peer"\]\[data-status="offline"\] \.pg-box \{ stroke-dasharray: 5 4; \}/);
  assert.match(css, /\.pg-node\[data-status="offline"\] \.pg-bar \{ fill: var\(--muted\); \}/);
  assert.match(css, /\.pv-node\[data-full="true"\] \.pg-bar \{ fill: var\(--warn\); \}/);
  assert.match(css, /\.pv-full-swatch \{[^}]*background: var\(--warn\); \}/);
}

/// The drawing's elements, each with what it says: the same objects while it changes in place.
const elementsOf = (box) => box.querySelectorAll(".pv-svg *");

async function inPlaceCases() {
  // Drawn again with only its counts moved on (a peer runs one more task, its queue grows, a
  // plan's step is done), the view changes them in place (#2332): every element of the drawing
  // stays, the focus and the pointer on them, and only their words change.
  const box = new Element("div");
  box.clientWidth = 1440;
  document.body.append(box);
  const opts = { label: "Plans" };
  V.show(box, graphOf(evening()), opts);
  const before = elementsOf(box);
  const card = (key) => box.querySelectorAll(".pv-node").find((g) => g.getAttribute("data-key") === key);
  const said = (key, role) => squash(card(key).querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent).join(" "));
  const office = card("peer:belton-devbox-office");
  office.focus();
  await fire(office, "pointerenter");
  const counted = evening();
  counted.peers[1].load = { running: 3, queued: 2, slots: 4 };
  V.show(box, graphOf(counted), opts);
  assert.equal(said("peer:belton-devbox2", "slots"), "1 of 4 slots free · 2 queued");
  const after = elementsOf(box);
  assert.equal(after.length, before.length);
  assert.ok(after.every((n, i) => n === before[i]), "every element of the drawing stays");
  assert.deepEqual([document.activeElement, card("peer:belton-devbox-office").getAttribute("data-lit")], [office, "self"]);
  // So do its statuses: a peer goes offline, its words and icon change where they are.
  const gone = evening();
  gone.peers[2].availability = { standby: true };
  gone.peers[1].load = { running: 3, queued: 2, slots: 4 };
  V.show(box, graphOf(gone), opts);
  assert.deepEqual([office.getAttribute("data-status"), said("peer:belton-devbox-office", "status")], ["offline", "Offline"]);
  assert.ok(elementsOf(box).every((n, i) => n === before[i]), "the same elements still");

  // What adds or drops something drawn (a plan, a line) draws it again, the focus kept on its card.
  const more = evening();
  more.tasks.push(...plan(790, { title: "New", issue: 1790, steps: [["new", "waiting"]] }));
  V.show(box, graphOf(more), opts);
  assert.ok(card("plan:790"), "the new plan is drawn");
  assert.notEqual(card("peer:belton-devbox-office"), office, "drawn again");
  assert.equal(document.activeElement, card("peer:belton-devbox-office"));
  box.remove();
}

function placesCases() {
  const graph = graphOf(evening());
  const places = (laid) => Object.fromEntries(plain(laid.cards).map((c) => [c.key, [c.row, c.slot]]));
  // Six places a row at 1440 px: the first chain's six layers fill the first row, left to right,
  // the plans of a layer that can run at once stacked in it as the plan view stacks steps; then
  // the side plans side by side, 718 and 730 after it, and #1053's chain, which wraps onto the
  // next row like text, and the plan that ended.
  const wide = plain(V.layout(graph, { width: 1440 }));
  assert.deepEqual(places(wide), {
    "plan:634": [0, 0], "plan:752": [0, 0], "plan:743": [0, 1], "plan:644": [0, 1], "plan:659": [0, 2],
    "plan:668": [0, 3], "plan:677": [0, 3], "plan:689": [0, 4], "plan:698": [0, 5],
    "plan:700": [1, 0], "plan:718": [1, 1], "plan:730": [1, 2], "plan:724": [1, 3], "wait:#1053": [1, 4], "plan:761": [1, 5],
    "plan:762": [2, 0], "plan:640": [2, 1],
  });
  const at = (key) => wide.cards.find((c) => c.key === key);
  assert.ok(at("plan:752").x === at("plan:634").x && at("plan:752").y >= at("plan:634").y + at("plan:634").h + L.SIZE.gapY, "752 under 634");
  // Three places a row at 760 px, eight at 1920.
  assert.deepEqual(places(V.layout(graph, { width: 760 })), {
    "plan:634": [0, 0], "plan:752": [0, 0], "plan:743": [0, 1], "plan:644": [0, 1], "plan:659": [0, 2],
    "plan:668": [1, 0], "plan:677": [1, 0], "plan:689": [1, 1], "plan:698": [1, 2],
    "plan:700": [2, 0], "plan:718": [2, 1], "plan:730": [2, 2], "plan:724": [3, 0], "wait:#1053": [3, 1], "plan:761": [3, 2],
    "plan:762": [4, 0], "plan:640": [4, 1],
  });
  assert.deepEqual(places(V.layout(graph, { width: 1920 })), {
    "plan:634": [0, 0], "plan:752": [0, 0], "plan:743": [0, 1], "plan:644": [0, 1], "plan:659": [0, 2],
    "plan:668": [0, 3], "plan:677": [0, 3], "plan:689": [0, 4], "plan:698": [0, 5], "plan:700": [0, 6], "plan:718": [0, 7],
    "plan:730": [1, 0], "plan:724": [1, 1], "wait:#1053": [1, 2], "plan:761": [1, 3], "plan:762": [1, 4], "plan:640": [1, 5],
  });
  // Every arrow goes to a later place: on in its row, or on a row below.
  for (const a of wide.arrows) {
    const [s, t] = [at(a.from), at(a.to)];
    assert.ok(t.row > s.row || (t.row === s.row && t.slot > s.slot), `${a.from} -> ${a.to} reads left to right`);
  }
  // The plan view's layout on its own stacks each plan no wait holds in its first layer, one
  // under another; the Plans view asks it for them side by side.
  const steps = graph.nodes.map((n) => ({ id: n.key, kind: "plan", after: n.after }));
  assert.deepEqual(plain(L.layout(steps, { width: 1440, measure: G.measure }).parts[0].layers[0]),
    ["plan:634", "plan:752", "plan:700", "plan:718", "plan:724", "wait:#1053", "plan:640"]);
  assert.deepEqual(plain(L.layout(steps, { width: 1440, measure: G.measure, sideBySide: true }).parts[0].layers.map((l) => l.length)),
    [2, 2, 1, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]);
  // Its cards have no kind line: their own lines say what they are; the strip's room has no words.
  assert.ok(wide.cards.every((c) => !c.lines.some((l) => l.role === "kind")));
  const room = at("plan:752").lines.find((l) => l.role === "strip");
  assert.deepEqual([room.text, room.lineHeight, room.space], ["", 16, true]);
}

/// The Plans view drawn in `box` (its plain layout `laid`, for a view `width` px wide) reads at
/// full size, as the plan view's cases check their own: at 100%, as wide as its view; no text
/// under 12 px, each line inside its card and none cut short, each card as tall as its lines; no
/// card or heading overlapping another, all inside the canvas; every arrow straight lines across
/// and down through the gaps only, from its plan's card's right side to its label on the left of
/// the card it goes to; and screen reader names on the cards and the arrows as in the plan view:
/// each card a focusable image named with what it says, the arrows hidden from screen readers,
/// each said in the name of the card it goes to with where it comes from, and each issue a link
/// that says it opens a new tab. `acting`: drawn as the page draws it, a plan's card is a button
/// that opens its plan view, named so, and its buttons are each a target 24 px square at least,
/// inside its card under its lines, overlapping nothing, their words inside them, each a
/// focusable button named for what it does to its plan, or to its step that waits for room.
function readable(box, laid, width, at, acting = false) {
  const svgEl = box.querySelector(".pv-svg");
  assert.equal(laid.scale, 1, `${at}: at 100%`);
  assert.equal(laid.width, width, `${at}: as wide as its view, nothing to scroll sideways`);
  assert.deepEqual(["width", "height", "viewBox"].map((k) => svgEl.getAttribute(k)), [String(laid.width), String(laid.height), `0 0 ${laid.width} ${laid.height}`],
    `${at}: drawn as large as its layout, never shrunk`);
  const texts = svgEl.querySelectorAll("text");
  assert.ok(texts.length > 0 && texts.every((t) => Number(t.getAttribute("font-size")) >= 12), `${at}: no text under 12 px`);

  const cards = [...laid.peers, ...laid.cards];
  const boxes = [
    ...cards.map((c) => ({ x: c.x, y: c.y, w: c.w, h: c.h, what: c.key })),
    ...laid.heads.map((l) => ({ x: l.x, y: l.top, w: G.measure(l.text, l), h: l.lineHeight, what: `the heading ${l.text}` })),
  ];
  boxes.forEach((a, i) => {
    assert.ok(a.x >= 0 && a.y >= 0 && a.x + a.w <= laid.width && a.y + a.h <= laid.height, `${at}: ${a.what} is inside the canvas`);
    for (const b of boxes.slice(i + 1)) assert.ok(!overlap(a, b), `${at}: ${a.what} and ${b.what} overlap`);
  });
  for (const c of cards) {
    const g = box.querySelectorAll(".pv-node").find((el) => el.getAttribute("data-key") === c.key);
    const link = box.querySelectorAll(".pv-nodes a").find((a) => a.getAttribute("data-link-of") === c.key);
    const drawn = [...g.querySelectorAll("text"), ...(link ? link.querySelectorAll("text") : [])];
    assert.equal(drawn.length, c.lines.filter((l) => !l.space).length, `${at}: ${c.key} draws each of its lines`);
    for (const t of drawn) {
      const font = { size: Number(t.getAttribute("font-size")), weight: Number(t.getAttribute("font-weight")), mono: t.getAttribute("class").split(" ").includes("pg-mono") };
      const [x, y] = [Number(t.getAttribute("x")), Number(t.getAttribute("y"))];
      const said = `${at}: ${c.key}'s "${t.textContent}"`;
      assert.ok(x >= 16 && x + G.measure(t.textContent, font) <= c.w - 12, `${said} runs past its card's edge`);
      assert.ok(y - font.size >= 0 && y + font.size / 4 <= c.h, `${said} is cut at its card's top or bottom`);
      assert.ok(!t.textContent.includes("…"), `${said} is cut short`);
    }
    const last = c.lines.at(-1);
    assert.equal(c.h, last.top + last.lineHeight + L.SIZE.cardY, `${at}: ${c.key} is as tall as its lines`);
    // A focusable image named with what it says (drawn with no actions, none of the cards does
    // anything); drawn as the page draws it, a plan's card is a button that opens its plan view.
    const opens = acting && c.type === "plan";
    assert.deepEqual(["role", "tabindex", "aria-label"].map((k) => g.getAttribute(k)),
      [opens ? "button" : "img", "0", opens ? `${c.label}. Open its plan view` : c.label], `${at}: ${c.key}'s name`);
    const named = c.type === "plan" ? `Plan ${c.node.id}: ` : c.type === "hold" ? `Wait no plan will meet: ${c.node.wait}. ` : `Peer ${c.peer.name}. `;
    assert.ok(c.label.startsWith(named), `${at}: ${c.label}`);
    if (link) assert.ok(link.getAttribute("aria-label").endsWith(" (opens a new tab)"), `${at}: ${c.key}'s issue says it opens a new tab`);

    const buttons = box.querySelectorAll(".pv-act").filter((b) => b.getAttribute("data-act-of") === c.key);
    assert.equal(buttons.length, c.acts.length, `${at}: ${c.key} draws each of its buttons`);
    assert.ok(acting || !c.acts.length, `${at}: ${c.key} has no buttons drawn with no actions`);
    const lines = c.lines.filter((l) => !l.space).map((l) => ({ x: l.x, y: l.top, w: G.measure(l.text, l), h: l.lineHeight, what: `"${l.text}"` }));
    c.acts.forEach((a, i) => {
      const b = buttons[i];
      const name = `${at}: ${c.key}'s ${a.action}`;
      assert.equal(b.getAttribute("transform"), `translate(${a.x} ${a.y})`, `${name} is drawn as laid out`);
      assert.ok(a.w >= 24 && a.h >= 24, `${name} is a target 24 px square at least`);
      assert.ok(a.x >= 16 && a.x + a.w <= c.w - 12 && a.y >= 0 && a.y + a.h <= c.h - L.SIZE.cardY, `${name} is inside its card`);
      for (const other of c.acts.slice(i + 1)) assert.ok(!overlap(a, other), `${name} and ${other.action} overlap`);
      for (const l of lines) assert.ok(!overlap(a, l), `${name} is over ${l.what}`);
      const t = b.querySelector("text");
      const font = { size: Number(t.getAttribute("font-size")), weight: Number(t.getAttribute("font-weight")), mono: false };
      const [x, y] = [Number(t.getAttribute("x")), Number(t.getAttribute("y"))];
      assert.ok(font.size >= 12 && x > 0 && x + G.measure(t.textContent, font) < a.w && y - font.size >= 0 && y + font.size / 4 <= a.h,
        `${name}'s words are inside it`);
      assert.deepEqual(["role", "tabindex"].map((k) => b.getAttribute(k)), ["button", "0"], `${name} is a focusable button`);
      // Named for what it does to its plan, or to its step that waits for room (#1839).
      const id = c.node.id;
      const moved = ["Move up", "Move down", "Move to top"].map((m) => `${m}: ${a.step == null ? `plan ${id}` : `step ${a.step} of plan ${id}`}`);
      const names = a.step == null ? [`Pause plan ${id}`, `Resume plan ${id}`, `Start plan ${id} now`, `Priority for plan ${id}`, ...moved] : moved;
      assert.ok(names.includes(b.getAttribute("aria-label")), `${name}: ${b.getAttribute("aria-label")}`);
    });
  }

  const paths = svgEl.querySelectorAll(".pv-edges path");
  assert.equal(svgEl.querySelector(".pv-edges").getAttribute("aria-hidden"), "true", `${at}: the arrows are said in the cards' names`);
  assert.equal(paths.length, laid.arrows.length, `${at}: every arrow is drawn`);
  const byKey = new Map(cards.map((c) => [c.key, c]));
  laid.arrows.forEach((a, i) => {
    const name = `${at}: the arrow ${a.from} -> ${a.to}`;
    const [s, t] = [byKey.get(a.from), byKey.get(a.to)];
    assert.deepEqual(pointsOf(paths[i].getAttribute("d")), a.points, `${name} is drawn as laid out`);
    const [first, last] = [a.points[0], a.points.at(-1)];
    assert.ok(first.x === s.x + s.w && first.y > s.y && first.y < s.y + s.h, `${name} leaves its card's right side`);
    const port = t.lines.find((l) => l.role === a.port);
    assert.deepEqual([last.x, last.y], [t.x, Math.round((t.y + port.top + port.lineHeight / 2) * 10) / 10], `${name} ends at its label`);
    for (let k = 1; k < a.points.length; k += 1) {
      const [p, q] = [a.points[k - 1], a.points[k]];
      assert.ok(p.x === q.x || p.y === q.y, `${name} goes straight across or down`);
      const line = { x: Math.min(p.x, q.x), y: Math.min(p.y, q.y), w: Math.abs(q.x - p.x), h: Math.abs(q.y - p.y) };
      for (const b of boxes) assert.ok(!crosses(line, b), `${name} goes through ${b.what}`);
    }
    assert.ok(a.points.every((pt) => pt.x >= 0 && pt.x <= laid.width && pt.y >= 0 && pt.y <= laid.height), `${name} stays in the canvas`);
    // Said in the name of the card it goes to, with where it comes from.
    const from = s.type === "plan" ? `, from plan ${s.node.id}` : ", which no plan will meet";
    assert.ok(t.label.includes(`aits for ${a.label}${from}`), `${name} is said in ${t.label}`);
  });
}

function sizesCases() {
  const sizes = [760, 1440, 1920];
  for (const [name, state, label] of [
    ["the evening", evening(), "Plans: 16 plans, 1 wait no plan will meet, 5 peers"],
    ["the stuck plans", stuck(), "Plans: 20 plans, 7 waits no plan will meet"],
  ]) {
    for (const width of sizes) {
      const { box, laid } = viewOf(state, width);
      readable(box, laid, width, `${name} at ${width} px`);
      assert.equal(box.querySelector(".pv-svg").getAttribute("aria-label"), label);
      box.remove();
    }
  }
  // With no plan, the view says so, at 100% too.
  const none = viewOf({ tasks: [], peers: [] }, 760);
  readable(none.box, none.laid, 760, "no plans");
  assert.deepEqual(none.laid.empty.map((l) => l.text), ["No plans are running, waiting or paused here, and none ended in the last day."]);
  none.box.remove();
  // Two plans that wait for each other: the arrow back to the first goes under their row and up
  // the left margin into it, through the gaps only too.
  const ring = viewOf({ tasks: [
    ...plan(801, { title: "A", issue: 1801, steps: [["a", "waiting"]], waits: [onIssue("#1802", "B", 802)] }),
    ...plan(802, { title: "B", issue: 1802, steps: [["b", "waiting"]], waits: [onIssue("#1801", "A", 801)] }),
  ] }, 760);
  readable(ring.box, ring.laid, 760, "a ring of waits");
  assert.deepEqual(ring.laid.arrows.map((a) => [a.from, a.to, labelOf(ring.laid, a)]), [
    ["plan:802", "plan:801", "Waits for #1802 to merge"],
    ["plan:801", "plan:802", "Waits for #1801 to merge"],
  ]);
  ring.box.remove();
}

async function keysCases() {
  const { box, card } = viewOf(evening());
  // Tab goes through the peers, then the plans chain by chain, each plan's issue after its card.
  const stops = box.querySelectorAll('.pv-svg [tabindex="0"], .pv-svg a')
    .map((el) => el.getAttribute("data-key") ?? `issue of ${el.getAttribute("data-link-of")}`);
  assert.deepEqual(stops.slice(0, 9), [
    "peer:belton-devbox", "peer:belton-devbox2", "peer:belton-devbox-office", "peer:belton-devbox-office2", "peer:old-peer",
    "plan:634", "issue of plan:634", "plan:743", "issue of plan:743",
  ]);
  assert.equal(stops.filter((s) => !s.startsWith("issue of")).length, 5 + 17);
  // The arrow keys follow the arrows: Right to the first plan that waits for a card, Left back to
  // the first it waits for; Up and Down move in its layer's stack, Left and Right along the
  // peers' row, and Home and End go to the first and last cards.
  const press = async (key) => {
    const event = await fire(document.activeElement, "keydown", { key });
    return document.activeElement.getAttribute("data-key") ?? event.defaultPrevented;
  };
  card("plan:752").focus();
  assert.equal(await press("ArrowRight"), "plan:644");
  assert.equal(await press("ArrowRight"), "plan:659");
  assert.equal(await press("ArrowRight"), "plan:668");
  assert.equal(await press("ArrowLeft"), "plan:743", "back to the plan its first wait is on");
  assert.equal(await press("ArrowLeft"), "plan:634");
  assert.equal(await press("ArrowLeft"), "plan:634", "it waits for nothing");
  assert.equal(await press("ArrowDown"), "plan:752", "down its layer's stack");
  assert.equal(await press("ArrowUp"), "plan:634");
  assert.equal(await press("Home"), "peer:belton-devbox");
  assert.equal(await press("ArrowRight"), "peer:belton-devbox2", "along the peers' row");
  assert.equal(await press("End"), "plan:640");

  // + zooms in and 0 goes back to 100%; − never goes under it, so no text is under 12 px.
  const svgEl = box.querySelector(".pv-svg");
  const size = () => ["width", "height"].map((k) => Number(svgEl.getAttribute(k)));
  const [w, h] = size();
  assert.equal(w, 1440);
  await press("+");
  assert.deepEqual(size(), [1800, Math.round(h * 1.25)]);
  assert.equal(box.querySelector(".pg-zoom-level").textContent, "125%");
  assert.equal(svgEl.getAttribute("viewBox"), `0 0 ${w} ${h}`, "zoomed, the drawing is the same, larger");
  await press("0");
  assert.deepEqual(size(), [w, h]);
  await press("-");
  assert.deepEqual(size(), [w, h], "never under 100%");
  const [zoomIn, zoomOut, reset] = box.querySelector(".pg-zoom").querySelectorAll("button");
  assert.deepEqual([zoomOut, reset].map((b) => b.getAttribute("aria-disabled")), ["true", "true"]);
  await fire(zoomIn, "click");
  assert.equal(size()[0], 1800);
  await fire(reset, "click");
  assert.deepEqual(size(), [w, h]);

  // Drawn again as the plans move on (743 starts), in place: the focus stays on its card, or on
  // a link, and the view doesn't move.
  const moved = evening();
  for (const t of moved.tasks.filter((t) => t.plan === 743)) Object.assign(t, { status: "running", ...runs("belton-devbox-office", 1, "the model is working") });
  card("plan:668").focus();
  V.show(box, graphOf(moved));
  assert.equal(box.querySelectorAll(".pv").length, 1, "drawn again in place");
  assert.equal(document.activeElement, card("plan:668"));
  assert.equal(card("plan:743").getAttribute("data-status"), "running");
  const issue = () => box.querySelectorAll(".pv-nodes a").find((a) => a.getAttribute("data-link-of") === "plan:752");
  issue().focus();
  V.show(box, graphOf(moved));
  assert.equal(document.activeElement, issue(), "and on its issue");
  assert.ok(V.focusFirst(box));
  assert.equal(document.activeElement.getAttribute("data-key"), "peer:belton-devbox");
  box.remove();
}

// ---------- the page: the Plans button, its dialog and the cards' buttons ----------

const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
/// How wide the Plans view's box is in its dialog in a window wider than the dialog: 1400 px less
/// its body's padding and its border, as View graph's.
const DIALOG_WIDTH = 1400 - 2 * 20 - 2;
/// The page's requests ({ url, method, body }), and what the agent answers one with: its JSON,
/// or it throws the agent's error. While `gate` is set, a request waits for it to open.
const requests = [];
let answer = (url) => assert.fail(`no request was expected: ${url}`);
let gate = null;
/// A gate the page's requests wait at until it opens.
function closedGate() {
  let open;
  const promise = new Promise((resolve) => {
    open = resolve;
  });
  return { promise, open };
}
/// What the page said in toasts, the steps it showed in Tasks, and how many timers it set.
const toasts = [];
const shownSteps = [];
let timers = 0;
/// What HTMLElement is to the page's code in a browser: an element of the page outside an SVG
/// drawing. confirmDialog gives the focus back to the HTML element that opened it, else to what
/// its focusFallback finds: the Plans view's buttons are in its drawing.
class HTMLElement {
  static [Symbol.hasInstance](el) {
    return el instanceof Element && !el.closest("svg");
  }
}

let pageUp = false;
/// Sets the page up around the Plans view, once: app.js's own Tasks pane (renderTasks, its plans'
/// cards with their Pause plan, Resume plan and Start without waiting, the parts these cases
/// don't look at stubbed as in tests/plan_view_places.test.cjs), the Tasks section and the
/// Plans, View graph and confirmation dialogs of ui/index.html, wired and guarded as app.js's
/// init does it, the page's clock at NOW, and the agent played by `answer`.
function page() {
  if (pageUp) return;
  pageUp = true;
  for (const head of ["let graphShown", "let plansOpener", "const pauseRequests", "const waitRequests", "const openOverlaps"]) {
    vm.runInContext(statement(head), sandbox);
  }
  vm.runInContext(`Date.now = () => ${NOW};`, sandbox);
  const stored = new Map();
  Object.assign(sandbox, {
    HTMLElement, CSS: { escape: (s) => s },
    setTimeout: (...args) => {
      timers += 1;
      return setTimeout(...args);
    },
    setInterval: () => assert.fail("the page polls"),
    clearTimeout,
    localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, String(value)) },
    api: async (url, options = {}) => {
      requests.push({ url, method: options.method ?? "GET", body: options.body ?? null });
      if (gate) await gate.promise;
      return answer(url, options);
    },
    toast: (message, kind) => toasts.push(kind ? `${kind}: ${message}` : message),
    // A menu (ui/menu.js) is placed in the window, measured again in the next frame.
    innerWidth: 1600, innerHeight: 1000, requestAnimationFrame: () => 0,
    // The settings the cards draw, read already (the page reads them as a card first asks, #3182).
    state: { tasks: [], runs: [], peers: [], runLinks: [], autoResumes: [], squads: [], projects: [], mergeFreeze: null },
    autoResumeEnabled: true, authLost: false,
    openPlans: new Map(), openResults: new Map(),
    duration: () => "1s", providerLabel: () => "Copilot",
    promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
    statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
    icon: () => null, ICONS: {}, cancelTask: () => {}, stepMovable: () => false,
    stepRetryRequests: new Set(), stepRetryErrors: new Map(),
    renderSquads: () => {}, loadBadge: () => null, renderMergeCard() {},
    renderPeers() {}, renderProjects() {}, renderWorkers() {}, redrawChats() {},
    // Enter on a step of a plan's view shows its task in Tasks.
    showStep: (id) => shownSteps.push(id),
  });
  for (const file of ["models.js", "resume.js", "task-clear.js"]) {
    vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
  }
  mount(index, "section", 'aria-labelledby="tasks-h"');
  for (const id of ["plans-dialog", "graph-dialog", "confirm-dialog"]) mount(index, "dialog", `id="${id}"`);
  $("#plans-dialog-view").clientWidth = DIALOG_WIDTH;
  $("#graph-dialog-graph").clientWidth = DIALOG_WIDTH;
  // The dialogs, wired up as app.js's init does it: the Plans button, Close, the focus back where
  // it was, Cancel, and Escape.
  for (const wiring of [
    '$("#plans-btn").addEventListener("click"', '$("#plans-close").addEventListener("click"', '$("#plans-dialog").addEventListener("close"',
    '$("#graph-close").addEventListener("click"', '$("#graph-dialog").addEventListener("close"', '$("#confirm-cancel").addEventListener("click"',
  ]) {
    const line = app.split(/\r?\n/).find((l) => l.includes(wiring));
    assert.ok(line, `app.js has ${wiring}`);
    vm.runInContext(line, sandbox);
  }
  for (const id of ["plans-dialog", "graph-dialog", "confirm-dialog"]) {
    assert.match(app, new RegExp(`"#${id}"[^\\]]*\\]\\) guardDialog\\(\\$\\(id\\)\\)`), `app.js guards #${id}`);
    sandbox.guardDialog($(`#${id}`));
  }
}

/// The page's state is `s` (evening()'s, or one moved on), and Tasks shows it, as the page draws
/// it on each change.
function stateIs(s) {
  Object.assign(sandbox.state, { tasks: s.tasks, runs: s.runs ?? [], peers: s.peers ?? [], runLinks: s.runLinks ?? [] });
  sandbox.renderTasks();
}

/// The agent sends the tasks of plan `id`'s steps in `s` (a state moved on), one by one, as it
/// does live.
function sends(s, id) {
  for (const task of s.tasks.filter((t) => t.plan === id)) sandbox.applyEvent({ type: "task", task });
  sandbox.flushRedraws();
}

/// Presses the Plans button in Tasks from the keyboard's focus on it: the box of the Plans view
/// in its dialog.
async function openPlans() {
  const button = $("#plans-btn");
  button.focus();
  await fire(button, "click");
  assert.ok($("#plans-dialog").open, "the Plans button opens its dialog");
  return $("#plans-dialog-view");
}

/// Lets what the page started (a request, and what follows it) end.
async function settle() {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
}

const cardIn = (box, key) => box.querySelectorAll(".pv-node").find((g) => g.getAttribute("data-key") === key) ?? null;
/// Card `key`'s button in place `slot` ("pause" or "start") in `box`.
const actIn = (box, key, slot) => box.querySelectorAll(".pv-act")
  .find((b) => b.getAttribute("data-act-of") === key && b.getAttribute("data-slot") === slot) ?? null;
/// What card `key`'s buttons say, in order.
const actsOf = (box, key) => box.querySelectorAll(".pv-act").filter((b) => b.getAttribute("data-act-of") === key)
  .map((b) => b.querySelector("text").textContent);
/// What a button says, its name, and whether it is disabled (aria-disabled).
const buttonOf = (b) => [b.querySelector("text").textContent, b.getAttribute("aria-label"), b.getAttribute("aria-disabled")];
/// Plan `id`'s card in Tasks.
const tasksCard = (id) => $("#task-list").querySelector(`[data-plan="${id}"]`);

async function openCases() {
  page();
  stateIs(evening());
  // The Plans button: in the Tasks pane's header, a button named by its words, saying what it
  // shows in its tooltip.
  const button = $("#plans-btn");
  assert.ok($('[aria-labelledby="tasks-h"] .panel-head .head-actions').contains(button), "in the Tasks pane's header");
  assert.deepEqual([button.localName, button.getAttribute("type"), button.textContent, button.hasAttribute("hidden")], ["button", "button", "Plans", false]);
  assert.equal(button.getAttribute("title"), "Every plan running, waiting or paused here, and each that ended in the last day, as one graph");

  // Pressed, it opens the Plans view in its dialog, as View graph opens a plan's view: titled
  // and described, laid out for the dialog's width at 100%, every plan here on it, the focus on
  // its first card.
  const box = await openPlans();
  const dialog = $("#plans-dialog");
  assert.deepEqual([dialog.getAttribute("aria-labelledby"), $("#plans-dialog-h").textContent], ["plans-dialog-h", "Plans"]);
  assert.match($("#plans-dialog-desc").textContent, /^Every plan running, waiting or paused here, and each that ended in the last day, as one graph/);
  const svgEl = box.querySelector(".pv-svg");
  assert.equal(box.querySelectorAll(".pv").length, 1);
  assert.equal(svgEl.getAttribute("aria-label"), "Plans: 16 plans, 1 wait no plan will meet, 5 peers");
  assert.deepEqual([svgEl.getAttribute("width"), svgEl.getAttribute("viewBox").split(" ")[2]], [String(DIALOG_WIDTH), String(DIALOG_WIDTH)],
    "laid out for the dialog's width, at 100%");
  const shown = box.querySelectorAll(".pv-node").map((g) => g.getAttribute("data-key"));
  const graph = graphOf(evening());
  assert.deepEqual(shown, [...graph.peers.map((p) => `peer:${p.name}`), ...graph.nodes.map((n) => n.key)]);
  assert.equal(document.activeElement, cardIn(box, "peer:belton-devbox"), "the focus on its first card");
  // Each plan's card is a button that opens its plan view.
  assert.deepEqual(["role", "aria-label"].map((k) => cardIn(box, "plan:752").getAttribute(k)),
    ["button", `Plan 752: Plan cards. For issue #1399. Running, started ${when(ago(50))}. Normal priority. 3 steps: 1 running, 1 waiting, 1 done. impl: running on belton-devbox. Open its plan view`]);

  // In a dialog that uses the window, as View graph's: up to about 1400 px wide and as tall as a
  // dialog may be, the view's canvas filling the height left and scrolling in itself.
  assert.deepEqual([dialog.getAttribute("class"), dialog.getAttribute("aria-describedby")], ["wide tall", "plans-dialog-desc"]);
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /#plans-dialog \{ width: min\(1400px, calc\(100vw - 32px\)\); \}/);
  assert.match(css, /#plans-dialog-view \{ display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; \}/);
  assert.match(css, /#plans-dialog-view \.pv-canvas \{ flex: 1 1 0; min-height: 200px; max-height: none; \}/);

  // Escape closes it, the focus back on the Plans button; so does Close.
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, button);
  await openPlans();
  $("#plans-close").focus();
  await fire($("#plans-close"), "click");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, button);

  // A plan's card opens its plan view over it, live, as View graph on its card in Tasks does:
  // Enter on it, or a click.
  await openPlans();
  cardIn(box, "plan:752").focus();
  await fire(document.activeElement, "keydown", { key: "Enter" });
  const graphDialog = $("#graph-dialog");
  assert.ok(graphDialog.open && dialog.open, "the plan's view opens over the Plans view");
  assert.equal($("#graph-dialog-h").textContent, tasksCard(752).querySelector(".task-title").textContent);
  assert.equal($("#graph-dialog-graph").querySelector(".pg-svg").getAttribute("aria-label"), "Plan 752: 3 steps");
  assert.equal(document.activeElement.getAttribute("data-step"), "design", "on its first step");
  // Escape closes it alone, the focus back on the plan's card, even once the Plans view was drawn
  // again meanwhile (743 starts).
  const card = cardIn(box, "plan:752");
  sends(moved743(), 743);
  assert.notEqual(cardIn(box, "plan:752"), card, "the Plans view was drawn again");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!graphDialog.open && dialog.open);
  assert.equal(document.activeElement, cardIn(box, "plan:752"));
  await fire(cardIn(box, "plan:640"), "click");
  assert.ok(graphDialog.open, "a click opens an ended plan's view too");
  assert.equal($("#graph-dialog-graph").querySelector(".pg-svg").getAttribute("aria-label"), "Plan 640: 2 steps");
  // Enter on a step there shows its task in Tasks: both dialogs close, the focus going on to it.
  await fire(document.activeElement, "keydown", { key: "Enter" });
  assert.deepEqual(shownSteps, [6400]);
  assert.ok(!graphDialog.open && !dialog.open);
  assert.notEqual(document.activeElement, button, "not back to the Plans button");

  // A wait no plan will meet and a peer open nothing: images, Enter left to the page.
  await openPlans();
  for (const key of ["wait:#1053", "peer:belton-devbox"]) {
    cardIn(box, key).focus();
    const event = await fire(cardIn(box, key), "keydown", { key: "Enter" });
    assert.deepEqual([cardIn(box, key).getAttribute("role"), event.defaultPrevented, graphDialog.open], ["img", false, false], key);
  }
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.deepEqual(requests, [], "opening views sends nothing");
}

/// evening(), but plan 743 started: its wait on #1394 was met, and its step runs.
function moved743() {
  const s = evening();
  for (const t of s.tasks.filter((t) => t.plan === 743)) {
    Object.assign(t, { status: "running", ...runs("belton-devbox-office", 1, "the model is working") });
    t.plan_run = { ...t.plan_run, waits: t.plan_run.waits.map((w) => ({ ...w, state: "met", text: `${w.wait} is done`, open: false })) };
    delete t.paused;
  }
  return s;
}

/// evening(), but plan `id`'s owner paused it.
function pausedPlan(s, id) {
  for (const t of s.tasks.filter((t) => t.plan === id)) t.paused = { ...(t.paused ?? {}), plan: { by: "belton", at_ms: ago(0) } };
  return s;
}

async function pauseCases() {
  page();
  // With a team run this agent leads for carol, which its owner's team pauses, not this agent.
  const s = evening();
  s.tasks.push(...plan(790, { title: "Team run", steps: [["lead", "running", { for_peer: "carol", ...runs("belton-devbox", 3, "leading") }]],
    waits: [onIssue("#1399", "Plan cards", 752)] }));
  stateIs(s);
  const box = await openPlans();
  // Each plan's card offers the buttons its card in Tasks offers, in its words: Pause plan, or
  // Resume plan once paused, while it runs, waits or is paused, Start now (Start without
  // waiting in Tasks) while waits hold it, and Priority (#1839); an ended plan none, nor a team
  // run it leads, nor a wait no plan will meet. Moving a plan waiting to start is the Plans
  // view's own.
  const inTasks = (id) => {
    const card = tasksCard(id);
    return [
      ...card.querySelectorAll(`[data-pause="${id}:"]`).map((b) => b.textContent),
      ...card.querySelectorAll(`[data-wait-for="${id}:"]`).map(() => "Start now"),
      ...card.querySelectorAll(`#plan-priority-${id}`).map((b) => b.textContent),
    ];
  };
  const graph = graphOf(s);
  const moves = ["Move up", "Move down", "Move to top"];
  for (const n of planNodes(graph)) {
    assert.deepEqual(actsOf(box, n.key).filter((words) => !moves.includes(words)), inTasks(n.id), `plan ${n.id}`);
  }
  assert.deepEqual(Object.fromEntries(["752", "644", "730", "640", "790"].map((id) => [id, actsOf(box, `plan:${id}`)])), {
    752: ["Pause plan", "Priority"], 644: ["Pause plan", "Start now", "Priority", ...moves],
    730: ["Resume plan", "Start now", "Priority", ...moves], 640: [], 790: [],
  });
  assert.deepEqual(actsOf(box, "wait:#1053"), []);

  // Pause plan sends what Pause plan on its card in Tasks sends: POST /api/plans/752/pause.
  // While it runs, it says so, here and in Tasks, and does nothing; the focus stays on it.
  answer = (url) => ({ message: `Paused plan ${url.split("/")[3]} until you resume it.` });
  gate = closedGate();
  const pause = actIn(box, "plan:752", "pause");
  pause.focus();
  await fire(pause, "click");
  await settle();
  assert.deepEqual(requests, [{ url: "/api/plans/752/pause", method: "POST", body: '{"page":"tasks"}' }]);
  assert.deepEqual(buttonOf(actIn(box, "plan:752", "pause")), ["Pausing…", "Pausing plan 752…", "true"]);
  assert.equal(tasksCard(752).querySelector('[data-pause="752:"]').textContent, "Pausing…", "in Tasks too");
  await fire(actIn(box, "plan:752", "pause"), "click");
  await fire(actIn(box, "plan:752", "pause"), "keydown", { key: "Enter" });
  await settle();
  assert.equal(requests.length, 1, "pressed again while it runs, it sends nothing");
  // The plan shows as paused before the answer comes: its button turns into Resume plan, still
  // saying that it pauses.
  sends(pausedPlan(evening(), 752), 752);
  assert.deepEqual(buttonOf(actIn(box, "plan:752", "pause")), ["Pausing…", "Pausing plan 752…", "true"]);
  toasts.length = 0;
  gate.open();
  gate = null;
  await settle();
  assert.deepEqual(toasts, ["Paused plan 752 until you resume it."]);
  assert.deepEqual(buttonOf(actIn(box, "plan:752", "pause")), ["Resume plan", "Resume plan 752", null]);
  assert.equal(document.activeElement, actIn(box, "plan:752", "pause"), "the focus stays on the button, not on its card in Tasks");

  // Resume plan, from the keyboard, sends POST /api/plans/752/resume.
  await fire(document.activeElement, "keydown", { key: "Enter" });
  await settle();
  assert.deepEqual(requests.at(-1), { url: "/api/plans/752/resume", method: "POST", body: '{"page":"tasks"}' });
  // Space presses it too; the agent's refusal shows in its words, and the button is back.
  answer = () => {
    throw new Error("plan 730 isn't paused");
  };
  actIn(box, "plan:730", "pause").focus();
  const space = await fire(document.activeElement, "keydown", { key: " " });
  await settle();
  assert.ok(space.defaultPrevented);
  assert.deepEqual(requests.at(-1), { url: "/api/plans/730/resume", method: "POST", body: '{"page":"tasks"}' });
  assert.equal(toasts.at(-1), "error: plan 730 isn't paused");
  assert.deepEqual(buttonOf(actIn(box, "plan:730", "pause")), ["Resume plan", "Resume plan 730", null]);

  // The same requests as the buttons on the plans' cards in Tasks.
  await fire(document.activeElement, "keydown", { key: "Escape" });
  const sent = requests.splice(0);
  answer = () => ({});
  stateIs(evening());
  await fire(tasksCard(752).querySelector('[data-pause="752:"]'), "click");
  stateIs(pausedPlan(evening(), 752));
  await fire(tasksCard(752).querySelector('[data-pause="752:"]'), "click");
  await fire(tasksCard(730).querySelector('[data-pause="730:"]'), "click");
  await settle();
  assert.deepEqual(requests, sent);
  requests.length = 0;
}

async function startCases() {
  page();
  stateIs(evening());
  const box = await openPlans();
  const markers = [];
  answer = (url, options) => {
    markers.push({ ...options.headers });
    return { message: `Plan ${url.split("/")[3]} starts without waiting.` };
  };
  const confirm = $("#confirm-dialog");

  // Plan 668 waits for #1402 and #1397: Start now asks first, naming them, over the Plans view.
  const start = actIn(box, "plan:668", "start");
  assert.deepEqual(buttonOf(start), ["Start now", "Start plan 668 now", null]);
  start.focus();
  await fire(start, "click");
  assert.ok(confirm.open && $("#plans-dialog").open, "it asks first");
  assert.equal($("#confirm-h").textContent, "Start plan 668 now?");
  assert.equal($("#confirm-body").textContent, "Plan 668 (Plan graph) waits for #1402 to merge and #1397 to merge. Start now drops those waits: its steps that haven't started run as soon as they can. Its steps already done or running stay as they are.");
  assert.equal($("#confirm-ok").textContent, "Start plan 668 now");
  assert.deepEqual(requests, [], "nothing is sent while it asks");
  // Declined, it sends nothing, the focus back on Start now, which the view isn't scrolled to.
  document.scrolledTo = null;
  await fire($("#confirm-cancel"), "click");
  assert.equal(document.scrolledTo, null);
  await settle();
  assert.ok(!confirm.open && $("#plans-dialog").open);
  assert.deepEqual(requests, []);
  assert.equal(document.activeElement, actIn(box, "plan:668", "start"));
  // Escape there declines too.
  await fire(actIn(box, "plan:668", "start"), "keydown", { key: "Enter" });
  assert.ok(confirm.open);
  await fire($("#confirm-ok"), "keydown", { key: "Escape" });
  await settle();
  assert.ok(!confirm.open && $("#plans-dialog").open, "Escape closes the question, not the Plans view");
  assert.deepEqual(requests, []);

  // Confirmed, it sends DELETE /api/plans/668/waits, as Start without waiting on its card in
  // Tasks does, and says so while it runs, the focus staying on it.
  gate = closedGate();
  await fire(actIn(box, "plan:668", "start"), "click");
  assert.ok(confirm.open);
  confirm.returnValue = "ok";
  confirm.close();
  await settle();
  assert.deepEqual(requests, [{ url: "/api/plans/668/waits", method: "DELETE", body: null }]);
  assert.deepEqual(buttonOf(actIn(box, "plan:668", "start")), ["Starting…", "Starting plan 668…", "true"]);
  assert.equal(tasksCard(668).querySelector('[data-wait-for="668:"]').textContent, "Starting…", "in Tasks too");
  assert.equal(document.activeElement, actIn(box, "plan:668", "start"));
  gate.open();
  gate = null;
  await settle();
  assert.deepEqual(toasts.splice(0), ["Plan 668 starts without waiting."]);
  assert.deepEqual(markers, [{ "X-Proofkin-From": "web_ui", "X-Proofkin-Action": "start_now" }]);
  // The plan starts: its waits dropped, Start now is gone, and the focus is on its card.
  const s = evening();
  for (const t of s.tasks.filter((t) => t.plan === 668)) {
    t.plan_run = { ...t.plan_run, waits: t.plan_run.waits.map((w) => ({ ...w, state: "dropped", text: `Started without waiting for ${w.wait}` })) };
    delete t.paused;
  }
  sends(s, 668);
  assert.deepEqual(actsOf(box, "plan:668"), ["Pause plan", "Priority"]);
  assert.equal(document.activeElement, cardIn(box, "plan:668"));

  // A plan with one wait asks naming it.
  await fire(actIn(box, "plan:644", "start"), "click");
  assert.equal($("#confirm-h").textContent, "Start plan 644 now?");
  assert.match($("#confirm-body").textContent, /^Plan 644 \(Plan table\) waits for #1399 to merge\. Start now drops that wait: /);
  await fire($("#confirm-cancel"), "click");
  await settle();
  assert.equal(requests.length, 1);

  // The same request as Start without waiting on its card in Tasks, which doesn't ask.
  await fire(document.activeElement, "keydown", { key: "Escape" });
  const sent = requests.splice(0);
  stateIs(evening());
  await fire(tasksCard(668).querySelector('[data-wait-for="668:"]'), "click");
  await settle();
  assert.deepEqual(requests, sent);
  assert.deepEqual(markers[1], { "X-Proofkin-From": "web_ui" });
  requests.length = 0;
}

async function liveCases() {
  page();
  stateIs(evening());
  const box = await openPlans();
  cardIn(box, "plan:668").focus();
  const [sentBefore, timersBefore] = [requests.length, timers];
  // The agent sends a task as it changes, as it does live: plan 743 starts. Its card says so, as
  // its card in Tasks does, drawn again in place, the focus staying where it was.
  sends(moved743(), 743);
  assert.equal(box.querySelectorAll(".pv").length, 1, "drawn again in place");
  const said = (key, role) => squash(cardIn(box, key).querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent).join(" "));
  assert.equal(cardIn(box, "plan:743").getAttribute("data-status"), "running");
  assert.deepEqual([said("plan:743", "status"), said("plan:743", "running")], [`Running · started ${when(ago(60))}`, "data: running on belton-devbox-office"]);
  assert.deepEqual(actsOf(box, "plan:743"), ["Pause plan", "Priority"], "its wait met, nothing to start now");
  assert.equal(tasksCard(743).querySelector(".plan-bar").getAttribute("aria-valuetext"), "1 running");
  assert.equal(document.activeElement, cardIn(box, "plan:668"));
  // Its owner pauses plan 718 elsewhere (the command line): its card says so, and offers Resume plan.
  sends(pausedPlan(evening(), 718), 718);
  assert.deepEqual([cardIn(box, "plan:718").getAttribute("data-status"), actsOf(box, "plan:718")], ["paused", ["Resume plan", "Priority"]]);
  // A peer changes (its load, its pause): the peers' row says so.
  const peers = evening().peers.map((p) => (p.name === "belton-devbox-office" ? { ...p, paused: true, load: { running: 1, queued: 0, slots: 4 } } : p));
  assert.deepEqual([said("peer:belton-devbox-office", "status"), said("peer:belton-devbox-office", "slots")], ["Runs 1 plan step", "4 of 4 slots free"]);
  sandbox.applyEvent({ type: "peers", peers, trusted: [], ignored: [], squads: [], projects: [] });
  sandbox.flushRedraws();
  assert.deepEqual([said("peer:belton-devbox-office", "status"), said("peer:belton-devbox-office", "slots")], ["Paused · runs 1 plan step", "3 of 4 slots free"]);
  assert.equal(document.activeElement, cardIn(box, "plan:668"));
  // With no request or timer of its own.
  assert.deepEqual([requests.length - sentBefore, timers - timersBefore], [0, 0]);

  // Closed, a new state doesn't draw it; opened again, it shows the latest.
  await fire(document.activeElement, "keydown", { key: "Escape" });
  const drawn = box.querySelector(".pv-nodes");
  sends(evening(), 743);
  assert.equal(box.querySelector(".pv-nodes"), drawn, "not drawn while closed");
  await openPlans();
  assert.equal(cardIn(box, "plan:743").getAttribute("data-status"), "waiting");
  assert.deepEqual([requests.length - sentBefore, timers - timersBefore], [0, 0]);
  await fire(document.activeElement, "keydown", { key: "Escape" });
}

async function reachCases() {
  // Drawn as the page draws it: a plan's card opens its plan view, and its buttons press.
  const box = new Element("div");
  box.clientWidth = 1440;
  document.body.append(box);
  const opened = [];
  const pressed = [];
  const busy = new Map();
  const opts = {
    label: "Plans", onOpen: (n, card) => opened.push([n.key, card]), onAction: (n, action) => pressed.push(`${n.key} ${action}`),
    busy: (n, action) => busy.get(`${n.key} ${action}`) ?? null,
  };
  const graph = graphOf(evening());
  let laid = plain(V.show(box, graph, opts));
  // Tab goes through the peers, then the plans chain by chain, each with its issue and its
  // buttons, as the plan view's Tab goes through its steps and their links.
  const stops = () => box.querySelectorAll('.pv-svg [tabindex="0"], .pv-svg a').map((el) => el.getAttribute("data-key")
    ?? (el.getAttribute("data-link-of") ? `issue of ${el.getAttribute("data-link-of")}` : `${el.getAttribute("data-slot")} of ${el.getAttribute("data-act-of")}`));
  assert.deepEqual(stops().slice(5, 22), [
    "plan:634", "issue of plan:634", "pause of plan:634", "priority of plan:634",
    "plan:743", "issue of plan:743", "pause of plan:743", "start of plan:743", "priority of plan:743",
    "up of plan:743", "down of plan:743", "top of plan:743",
    "plan:752", "issue of plan:752", "pause of plan:752", "priority of plan:752", "plan:644",
  ]);
  // Every card and every button is reached by keyboard and has a name: each plan's card a
  // button that opens its plan view, the others images; and the help says so.
  const reached = box.querySelectorAll('.pv-svg [tabindex="0"]');
  assert.ok(reached.length > 22 && reached.every((el) => el.getAttribute("aria-label")), "named");
  assert.deepEqual(box.querySelectorAll(".pv-act").map((b) => b.getAttribute("aria-label")).slice(0, 4),
    ["Pause plan 634", "Priority for plan 634", "Pause plan 743", "Start plan 743 now"]);
  assert.match(box.querySelector(".pg-help").textContent, /each with its issue and its buttons; Enter on a plan opens its plan view;/);
  assert.ok(box.querySelectorAll(".pg-legend li").some((li) => li.textContent.startsWith("A plan's card opens its plan view")));

  // Enter or Space on a plan's card opens its plan view, with its card to focus again; a click
  // too. A wait's or a peer's card opens nothing.
  const card = (key) => cardIn(box, key);
  const press = async (key) => {
    const event = await fire(document.activeElement, "keydown", { key });
    return event.defaultPrevented;
  };
  card("plan:752").focus();
  assert.ok(await press("Enter"));
  assert.ok(await press(" "));
  await fire(card("plan:640"), "click");
  assert.deepEqual(opened.map(([key, el]) => [key, el === card(key)]), [["plan:752", true], ["plan:752", true], ["plan:640", true]]);
  card("wait:#1053").focus();
  assert.ok(!(await press("Enter")));
  await fire(card("peer:belton-devbox"), "click");
  assert.equal(opened.length, 3);
  // The arrow keys still follow the arrows, Home and End too, and + and − zoom from a button.
  card("plan:752").focus();
  assert.ok(await press("ArrowRight"));
  assert.equal(document.activeElement, card("plan:644"));
  actIn(box, "plan:644", "start").focus();
  assert.ok(await press("+"));
  assert.equal(box.querySelector(".pg-zoom-level").textContent, "125%");
  assert.ok(await press("0"));
  assert.ok(!(await press("ArrowRight")), "the arrow keys move between cards only");

  // Enter or Space on a button presses it, a click too.
  assert.ok(await press("Enter"));
  actIn(box, "plan:730", "pause").focus();
  assert.ok(await press(" "));
  await fire(actIn(box, "plan:761", "start"), "click");
  assert.deepEqual(pressed.splice(0), ["plan:644 start", "plan:730 resume", "plan:761 start"]);
  // While its request runs, it says so in its words and its name, aria-disabled, and does
  // nothing; drawn again, the focus stays on it, and on it as it turns into Resume plan.
  busy.set("plan:752 pause", "Pausing…");
  actIn(box, "plan:752", "pause").focus();
  V.show(box, graph, opts);
  assert.deepEqual(buttonOf(actIn(box, "plan:752", "pause")), ["Pausing…", "Pausing plan 752…", "true"]);
  assert.equal(document.activeElement, actIn(box, "plan:752", "pause"));
  await press("Enter");
  await fire(actIn(box, "plan:752", "pause"), "click");
  assert.deepEqual(pressed, []);
  busy.clear();
  const paused = graphOf(pausedPlan(evening(), 752));
  V.show(box, paused, opts);
  assert.deepEqual(buttonOf(actIn(box, "plan:752", "pause")), ["Resume plan", "Resume plan 752", null]);
  assert.equal(document.activeElement, actIn(box, "plan:752", "pause"));
  // A button gone (the plan ended), the focus goes to its card.
  const ended = evening();
  for (const t of ended.tasks.filter((t) => t.plan === 752)) Object.assign(t, { status: "done", finished_ms: ago(1), plan_run: { ...t.plan_run, ended_ms: ago(1) } });
  V.show(box, graphOf(ended), opts);
  assert.deepEqual(actsOf(box, "plan:752"), []);
  assert.equal(document.activeElement, card("plan:752"));
  box.remove();

  // At 760, 1440 and 1920 px, its buttons read too, as the cards' lines do: each a target 24 px
  // square at least inside its card, under its lines, nothing overlapping, its words inside it,
  // and the plan's card as tall as they need. Two that don't fit side by side in a card wrap
  // onto a second row, like words.
  const gap = (a, b) => [b.x - a.x, b.y - (a.y + a.h)];
  for (const width of [760, 1440, 1920]) {
    const at = new Element("div");
    at.clientWidth = width;
    document.body.append(at);
    laid = plain(V.show(at, graph, opts));
    readable(at, laid, width, `${width} px`, true);
    assert.ok(laid.cards.filter((c) => c.acts.length).every((c) => c.lines.at(-1).role === "actions"), "under the card's lines");
    const two = laid.cards.find((c) => c.key === "plan:644").acts;
    assert.deepEqual([two.map((a) => a.action), gap(...two)], [["pause", "start", "priority", "up", "down", "top"], [0, 6]], `${width} px: wrapped`);
    at.remove();
  }
  // In a card wide enough (a lone chain's), they sit side by side, and the card is shorter.
  const lone = { tasks: plan(801, { title: "Lone", issue: 1801, steps: [["a", "waiting"]], waits: [onIssue("#1802", "Elsewhere")] }), peers: [] };
  const wide = new Element("div");
  wide.clientWidth = 1440;
  document.body.append(wide);
  laid = plain(V.show(wide, graphOf(lone), opts));
  readable(wide, laid, 1440, "a lone plan", true);
  const side = laid.cards.find((c) => c.key === "plan:801");
  assert.deepEqual([side.acts.map((a) => a.action), side.acts[1].y === side.acts[0].y, side.acts[1].x - side.acts[0].x - side.acts[0].w],
    [["pause", "start", "priority"], true, 8], "side by side");
  assert.equal(side.lines.at(-1).lineHeight, 6 + 24, "one row of buttons");
  wide.remove();
}

// ---------- a plan's priority and the order set by hand (#1839) ----------

/// What the Priority menu says each priority does.
const HINTS = [
  "Its work that waits for room starts before every other plan's",
  "Its work that waits for room starts before normal and low plans'",
  "As a plan without a priority line: in turn with the other normal plans",
  "Its work that waits for room starts after the other plans'",
];

function priorityCases() {
  // The graph: each plan's priority as its steps' tasks say it, normal when they don't, and when
  // they say one this page doesn't know (a newer agent's).
  const graph = graphOf(queued());
  assert.deepEqual([801, 813, 802, 805].map((id) => nodeOf(graph, id).priority), ["urgent", "high", "normal", "low"]);
  assert.ok(planNodes(graphOf(evening())).every((n) => n.priority === "normal"));
  const newer = queued();
  for (const t of newer.tasks.filter((t) => t.plan === 801)) t.plan_run.priority = "critical";
  assert.equal(nodeOf(graphOf(newer), 801).priority, "normal");

  // The view: a plan's card says its priority under its status while it hasn't ended, urgent and
  // high on a pill of their color behind their words, normal and low in the lines' muted words.
  const { box, card, said, laid } = viewOf(queued());
  assert.deepEqual([801, 813, 802, 805].map((id) => said(`plan:${id}`, "priority")),
    ["Urgent priority", "High priority", "Normal priority", "Low priority"]);
  const badge = (id) => card(`plan:${id}`).querySelector(".pv-badge");
  assert.deepEqual([801, 813].map((id) => badge(id).getAttribute("data-priority")), ["urgent", "high"]);
  assert.deepEqual([802, 805].map(badge), [null, null], "no badge for normal and low");
  for (const [id, priority] of [[801, "urgent"], [813, "high"]]) {
    const c = laid.cards.find((x) => x.key === `plan:${id}`);
    const line = c.lines.find((l) => l.role === "priority");
    assert.equal(c.lines.indexOf(line), c.lines.map((l) => l.role).lastIndexOf("status") + 1, "under its status");
    const r = Object.fromEntries(["x", "y", "width", "height"].map((k) => [k, Number(badge(id).getAttribute(k))]));
    const words = G.measure(line.text, line);
    assert.ok(r.x < line.x && r.x + r.width > line.x + words && r.x > 10 && r.x + r.width <= c.w - 8, `plan ${id}: its pill holds its words, in its card`);
    assert.deepEqual([r.y, r.height], [line.top, line.lineHeight]);
    const g = card(`plan:${id}`);
    const text = g.querySelector('text[data-role="priority"]');
    assert.ok(g.children.indexOf(badge(id)) < g.children.indexOf(text), "drawn under its words");
    assert.deepEqual([text.getAttribute("data-priority"), text.getAttribute("class")], [priority, "pg-line pv-priority"]);
  }
  // Its name says it, after its status.
  assert.match(card("plan:801").getAttribute("aria-label"), /^Plan 801: Fix sign-in\. For issue #2801\. Running, started [^.]+\. Urgent priority\. 1 step: 1 waiting\. /);
  // The legend says what the pill is.
  assert.ok(box.querySelectorAll(".pg-legend li").some((li) => li.textContent === "Badge: an urgent or high priority plan, whose work that waits for room starts first"));
  box.remove();
  // An ended plan's card doesn't say it, and with no plan urgent or high, the legend has no pill.
  const evening_ = viewOf(evening());
  assert.equal(evening_.said("plan:640", "priority"), "");
  assert.doesNotMatch(evening_.card("plan:640").getAttribute("aria-label"), /priority/);
  assert.ok(!evening_.box.querySelectorAll(".pg-legend li").some((li) => li.textContent.startsWith("Badge:")));
  evening_.box.remove();

  // The stylesheet: the pill and its words in the badges' colors (the words in the color, on its
  // soft tint), as the page's .badge.danger and .badge.warn are, and the system's in forced colors.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  for (const [priority, color] of [["urgent", "danger"], ["high", "warn"]]) {
    assert.match(css, new RegExp(`\\.pv-badge\\[data-priority="${priority}"\\] \\{ fill: var\\(--${color}-soft\\); \\}`));
    assert.match(css, new RegExp(`\\.pv-svg \\.pv-priority\\[data-priority="${priority}"\\] \\{ fill: var\\(--${color}\\); \\}`));
    assert.match(css, new RegExp(`\\.badge\\.${color} \\{ background: var\\(--${color}-soft\\); color: var\\(--${color}\\); \\}`));
  }
  assert.match(css, /@media \(forced-colors: active\) \{[^@]*\.pv-badge \{ fill: Canvas; stroke: CanvasText; \}[^@]*\.pv-svg \.pv-priority\[data-priority\] \{ fill: CanvasText; \}/);
}

function queueCases() {
  const graph = graphOf(queued());
  // Each plan's steps that wait for room: where, their place in words, whether they moved up a
  // priority for waiting long, and the ways each moves within its priority, next first.
  const steps = (id) => nodeOf(graph, id).queued.map((q) => [q.step, q.where, q.of, q.place, q.priority, q.raised, q.text, q.raisedText, q.moves]);
  assert.deepEqual(steps(801), [["fix", "peer", "belton-devbox", 1, "urgent", false, "1st in line on belton-devbox", null, []]]);
  assert.deepEqual(steps(809), [["perf", "peer", "belton-devbox", 2, "high", true, "2nd in line on belton-devbox", "moved up to high for waiting long", []]]);
  // At normal on belton-devbox, plans 802's, 803's and 808's steps, with a task that isn't a
  // plan's between them: the first moves down, the last up or to the top, the one between any way.
  assert.deepEqual(steps(802)[0].slice(0, 7), ["docs", "peer", "belton-devbox", 3, "normal", false, "3rd in line on belton-devbox"]);
  assert.deepEqual([802, 803, 808].map((id) => nodeOf(graph, id).queued[0].moves), [["down"], ["up", "down", "top"], ["up", "top"]]);
  // On an older peer, which starts its queue first in, first out: its place among this agent's
  // steps there, and no move.
  assert.deepEqual(steps(806), [["old", "peer", "old-peer", 1, "normal", false, "1st of your steps in line on old-peer", null, []]]);
  // In the boss's line for #devs: plan 804's moved up to high, alone at it; plans 807's and 814's
  // at normal; low plan 805's, low as its plan is.
  assert.deepEqual(steps(804), [["check", "line", "#devs", 1, "high", true, "1st in line for #devs", "moved up to high for waiting long", []]]);
  assert.deepEqual([807, 814, 805].map((id) => nodeOf(graph, id).queued[0].moves), [["down"], ["up", "top"], []]);
  assert.deepEqual(steps(805)[0].slice(4, 8), ["low", false, "4th in line for #devs", null]);
  // A step that doesn't wait for room has no place: running, or waiting for the steps before it.
  assert.deepEqual(planNodes(graphOf(evening())).flatMap((n) => n.queued), []);
  // Plans waiting to start: 811 and 812 at normal move any way (which goes first is the agent's
  // to say), 813 alone at high doesn't, and a plan that started doesn't wait to start.
  const start = (id) => [nodeOf(graph, id).waitingToStart, nodeOf(graph, id).moves];
  assert.deepEqual([811, 812, 813, 801].map(start), [[true, ["up", "down", "top"]], [true, ["up", "down", "top"]], [true, []], [false, []]]);

  // The peers: this agent's tasks in each one's queue, next first, each with its place and the
  // priority it waits at.
  const queueOf = (name) => graph.peers.find((p) => p.name === name).queue;
  assert.deepEqual(queueOf("belton-devbox"), { ranked: true, tasks: [
    { place: 1, plan: 801, step: "fix", task: null, priority: "urgent", text: "plan 801: fix · 1st in line · urgent" },
    { place: 2, plan: 809, step: "perf", task: null, priority: "high", text: "plan 809: perf · 2nd in line · high" },
    { place: 3, plan: 802, step: "docs", task: null, priority: "normal", text: "plan 802: docs · 3rd in line" },
    { place: 4, plan: null, step: null, task: 42, priority: "normal", text: "task #42 · 4th in line" },
    { place: 5, plan: 803, step: "lint", task: null, priority: "normal", text: "plan 803: lint · 5th in line" },
    { place: 6, plan: 808, step: "style", task: null, priority: "normal", text: "plan 808: style · 6th in line" },
  ] });
  assert.deepEqual(queueOf("old-peer"), { ranked: false, tasks: [
    { place: 1, plan: 806, step: "old", task: null, priority: "normal", text: "plan 806: old · 1st of yours" },
  ] });
  // A peer whose owner doesn't count this agent's priority against other bosses' tasks ranks it as
  // normal among them, and both cards say so.
  const lent = queued();
  lent.peers[0].queue.tasks[0].as_normal = true;
  const lentGraph = graphOf(lent);
  assert.equal(lentGraph.peers.find((p) => p.name === "belton-devbox").queue.tasks[0].text,
    "plan 801: fix · 1st in line · urgent, ranked as normal among other bosses' tasks");
  assert.deepEqual([nodeOf(lentGraph, 801).queued[0].asNormal, nodeOf(lentGraph, 801).queued[0].text],
    [true, "1st in line on belton-devbox, which ranks it as normal among other bosses' tasks"]);

  // The view: each plan's card lists its steps that wait for room, and the peers' cards their
  // queues in order, an older one's saying it starts its queue first in, first out.
  const { box, card, said } = viewOf(queued());
  assert.deepEqual([809, 804, 806].map((id) => said(`plan:${id}`, "queued-0")), [
    "perf: 2nd in line on belton-devbox, moved up to high for waiting long",
    "check: 1st in line for #devs, moved up to high for waiting long",
    "old: 1st of your steps in line on old-peer",
  ]);
  assert.match(card("plan:809").getAttribute("aria-label"), /\. perf: 2nd in line on belton-devbox, moved up to high for waiting long$/);
  assert.deepEqual([0, 1, 2, 3, 4, 5].map((i) => said("peer:belton-devbox", `queue-${i}`)), queueOf("belton-devbox").tasks.map((q) => q.text));
  assert.deepEqual([said("peer:old-peer", "queue-note"), said("peer:old-peer", "queue-0")],
    ["Its queue: first in, first out (an older release)", "plan 806: old · 1st of yours"]);
  assert.equal(said("peer:belton-devbox", "queue-note"), "");
  assert.equal(card("peer:old-peer").getAttribute("aria-label"),
    "Peer old-peer. Runs no plan step. Its free slots aren't known. Its queue: first in, first out (an older release). In its queue: plan 806: old, 1st of yours");
  assert.ok(box.querySelectorAll(".pg-legend li").some((li) => li.textContent === "Each peer: the plan steps it runs now, its free slots and your steps in its queue, next first"));
  box.remove();

  // Drawn as the page draws it, the ways each step moves are buttons under its line, before the
  // plan's own, reading at 760, 1440 and 1920 px as the others do.
  const opts = { label: "Plans", onOpen() {}, onAction() {}, busy: () => null };
  for (const width of [760, 1440, 1920]) {
    const at = new Element("div");
    at.clientWidth = width;
    document.body.append(at);
    const laid = plain(V.show(at, graphOf(queued()), opts));
    readable(at, laid, width, `the queues at ${width} px`, true);
    const moves = (id) => laid.cards.find((c) => c.key === `plan:${id}`).acts.filter((a) => a.step != null).map((a) => `${a.step} ${a.action}`);
    assert.deepEqual([802, 803, 808, 801, 806, 807, 814].map(moves),
      [["docs down"], ["lint up", "lint down", "lint top"], ["style up", "style top"], [], [], ["build down"], ["wire up", "wire top"]]);
    const c = laid.cards.find((x) => x.key === "plan:803");
    const [line, room, own] = ["queued-0", "queued-0-acts", "actions"].map((role) => c.lines.find((l) => l.role === role));
    assert.ok(room.top >= line.top + line.lineHeight && own.top >= room.top + room.lineHeight, `${width} px: under its line, before the plan's own`);
    assert.ok(c.acts.filter((a) => a.step).every((a) => a.y >= room.top && a.y + a.h <= room.top + room.lineHeight), `${width} px: in its room`);
    const lint = at.querySelectorAll(".pv-act").filter((b) => b.getAttribute("data-step") === "lint");
    assert.deepEqual(lint.map((b) => [b.getAttribute("data-slot"), b.getAttribute("aria-keyshortcuts")]),
      [["up:lint", "Alt+ArrowUp"], ["down:lint", "Alt+ArrowDown"], ["top:lint", "Alt+Shift+ArrowUp"]]);
    at.remove();
  }
}

async function orderCases() {
  page();
  stateIs(queued());
  const box = await openPlans();
  const [said, error] = [$("#plans-said"), $("#plans-error")];
  assert.deepEqual([said.textContent, error.textContent], ["", ""]);
  // A plan waiting to start with another at its priority moves up, down or to the top, by its
  // buttons or Alt+Up, Alt+Down and Alt+Shift+Up on its card; one alone at its priority doesn't.
  assert.deepEqual(actsOf(box, "plan:811"), ["Pause plan", "Start now", "Priority", "Move up", "Move down", "Move to top"]);
  assert.deepEqual(actsOf(box, "plan:813"), ["Pause plan", "Start now", "Priority"]);
  const up = actIn(box, "plan:811", "up");
  assert.deepEqual([...buttonOf(up), up.getAttribute("aria-keyshortcuts"), up.querySelector("title").textContent],
    ["Move up", "Move up: plan 811", null, "Alt+ArrowUp", "Before the one ahead of it at its priority (Alt+Up)"]);
  assert.equal(cardIn(box, "plan:811").getAttribute("aria-keyshortcuts"), "Alt+ArrowUp Alt+ArrowDown Alt+Shift+ArrowUp");
  assert.equal(cardIn(box, "plan:813").getAttribute("aria-keyshortcuts"), null);
  assert.match(box.querySelector(".pg-help").textContent,
    /; on a plan waiting to start, Alt\+Up and Alt\+Down move it among the plans waiting at its priority and Alt\+Shift\+Up to the top, and on the buttons of a step that waits for room they move that step; /);

  // Move up sends POST /api/plans/811/order {"to":"up"}. While it runs it says so, the plan's
  // other moves do nothing, and the focus stays on it; the agent's answer shows over the view.
  answer = (url) => ({ message: `Plan ${url.split("/")[3]} is 1st of the normal plans waiting to start.` });
  gate = closedGate();
  up.focus();
  await fire(up, "click");
  await settle();
  assert.deepEqual(requests, [{ url: "/api/plans/811/order", method: "POST", body: '{"to":"up"}' }]);
  assert.deepEqual(buttonOf(actIn(box, "plan:811", "up")), ["Moving…", "Moving plan 811…", "true"]);
  assert.deepEqual(buttonOf(actIn(box, "plan:811", "top")), ["Move to top", "Move to top: plan 811", "true"]);
  assert.equal(document.activeElement, actIn(box, "plan:811", "up"));
  await fire(actIn(box, "plan:811", "top"), "click");
  await fire(cardIn(box, "plan:811"), "keydown", { key: "ArrowDown", altKey: true });
  await settle();
  assert.equal(requests.length, 1, "nothing more while it moves");
  gate.open();
  gate = null;
  await settle();
  assert.deepEqual([said.textContent, said.getAttribute("role"), error.textContent], ["Plan 811 is 1st of the normal plans waiting to start.", "status", ""]);
  assert.deepEqual(buttonOf(actIn(box, "plan:811", "up")), ["Move up", "Move up: plan 811", null]);
  assert.equal(document.activeElement, actIn(box, "plan:811", "up"));

  // On its card, Alt+Down moves it down and Alt+Shift+Up to the top, the focus staying there;
  // Alt+Up on a plan that doesn't move sends nothing, and moves no focus as Up would.
  const alt = async (key, shiftKey = false) => {
    const event = await fire(document.activeElement, "keydown", { key, altKey: true, shiftKey });
    await settle();
    return event.defaultPrevented;
  };
  cardIn(box, "plan:812").focus();
  assert.ok(await alt("ArrowDown"));
  assert.ok(await alt("ArrowUp", true));
  assert.deepEqual(requests.slice(1).map((r) => [r.url, r.body]), [["/api/plans/812/order", '{"to":"down"}'], ["/api/plans/812/order", '{"to":"top"}']]);
  assert.equal(document.activeElement, cardIn(box, "plan:812"));
  cardIn(box, "plan:813").focus();
  assert.ok(await alt("ArrowUp"));
  assert.equal(requests.length, 3);
  assert.equal(document.activeElement, cardIn(box, "plan:813"));

  // The agent's refusal shows over the view, in its words, in place of its last answer.
  answer = () => {
    throw new Error("plan 811 doesn't move: it is first in line already");
  };
  await fire(actIn(box, "plan:811", "top"), "click");
  await settle();
  assert.deepEqual([error.textContent, error.getAttribute("role"), said.textContent], ["plan 811 doesn't move: it is first in line already", "alert", ""]);

  // A step that waits for room moves by the buttons under its line, the ways it can.
  const stepActs = (id, step) => box.querySelectorAll(".pv-act")
    .filter((b) => b.getAttribute("data-act-of") === `plan:${id}` && b.getAttribute("data-step") === step).map((b) => b.querySelector("text").textContent);
  assert.deepEqual([[802, "docs"], [803, "lint"], [808, "style"], [801, "fix"], [806, "old"], [807, "build"], [814, "wire"]].map(([id, s]) => stepActs(id, s)),
    [["Move down"], ["Move up", "Move down", "Move to top"], ["Move up", "Move to top"], [], [], ["Move down"], ["Move up", "Move to top"]]);
  const lintUp = actIn(box, "plan:803", "up:lint");
  assert.deepEqual([...buttonOf(lintUp), lintUp.getAttribute("data-step")], ["Move up", "Move up: step lint of plan 803", null, "lint"]);
  // Enter sends POST /api/plans/803/steps/lint/order {"to":"up"}, saying so while it runs.
  answer = (url) => ({
    message: `Step ${url.split("/")[5]} of plan ${url.split("/")[3]} is 1st of your normal steps in belton-devbox's queue, which starts them in that order.`,
    line: { place: 1, of: "belton-devbox", priority: "normal" },
  });
  gate = closedGate();
  lintUp.focus();
  await fire(lintUp, "keydown", { key: "Enter" });
  await settle();
  assert.deepEqual(requests.at(-1), { url: "/api/plans/803/steps/lint/order", method: "POST", body: '{"to":"up"}' });
  assert.deepEqual(buttonOf(actIn(box, "plan:803", "up:lint")), ["Moving…", "Moving step lint of plan 803…", "true"]);
  assert.deepEqual(buttonOf(actIn(box, "plan:803", "down:lint")), ["Move down", "Move down: step lint of plan 803", "true"]);
  assert.deepEqual(buttonOf(actIn(box, "plan:811", "up")), ["Move up", "Move up: plan 811", null], "another plan's moves go on");
  gate.open();
  gate = null;
  await settle();
  assert.deepEqual([said.textContent, error.textContent], ["Step lint of plan 803 is 1st of your normal steps in belton-devbox's queue, which starts them in that order.", ""]);
  assert.equal(document.activeElement, actIn(box, "plan:803", "up:lint"));
  // On its buttons, Alt+Down moves it down; on a step in the boss's line, Alt+Shift+Up to the top.
  assert.ok(await alt("ArrowDown"));
  assert.deepEqual(requests.at(-1), { url: "/api/plans/803/steps/lint/order", method: "POST", body: '{"to":"down"}' });
  actIn(box, "plan:814", "up:wire").focus();
  assert.ok(await alt("ArrowUp", true));
  assert.deepEqual(requests.at(-1), { url: "/api/plans/814/steps/wire/order", method: "POST", body: '{"to":"top"}' });
  // Alt+Up on a step that is first sends nothing.
  const sent = requests.length;
  actIn(box, "plan:802", "down:docs").focus();
  assert.ok(await alt("ArrowUp"));
  assert.equal(requests.length, sent);
  await fire(document.activeElement, "keydown", { key: "Escape" });
  requests.length = 0;
}

/// queued(), but plan 802's priority is `priority`, as the agent says once it changed.
function queuedAt(priority) {
  const s = queued();
  for (const t of s.tasks.filter((t) => t.plan === 802)) t.plan_run = { ...t.plan_run, priority };
  return s;
}

async function priorityMenuCases() {
  page();
  stateIs(queued());
  const box = await openPlans();
  const dialog = $("#plans-dialog");
  const said = $("#plans-said");
  // Priority on a running plan's card: a menu button named for its plan, which says what it does.
  const button = () => actIn(box, "plan:802", "priority");
  assert.deepEqual([...buttonOf(button()), ...["aria-haspopup", "aria-expanded"].map((k) => button().getAttribute(k))],
    ["Priority", "Priority for plan 802", null, "menu", "false"]);
  assert.equal(button().querySelector("title").textContent,
    "Change the plan's priority: its work that waits for room starts in that order, and its steps that run go on");
  // Pressed, its menu opens in the dialog (outside it, the page is inert), the button saying so:
  // each priority with what it does, the plan's checked and focused.
  button().focus();
  await fire(button(), "click");
  const menu = () => $("#plans-priority-menu");
  assert.ok(menu()?.popoverOpen && dialog.contains(menu()), "open in the dialog");
  assert.deepEqual([menu().getAttribute("role"), menu().getAttribute("aria-label"), button().getAttribute("aria-expanded"), button().getAttribute("aria-controls")],
    ["menu", "Priority for plan 802", "true", "plans-priority-menu"]);
  const items = () => menu().querySelectorAll("[role=menuitemradio]");
  const choice = (item) => `${item.getAttribute("aria-checked") === "true" ? "*" : ""}${item.querySelector(".menu-text").children[0].textContent}`;
  assert.deepEqual(items().map(choice), ["Urgent", "High", "*Normal", "Low"]);
  assert.deepEqual(items().map((item) => item.querySelector(".menu-hint").textContent), HINTS);
  assert.equal(document.activeElement, items()[2]);
  await fire(document.activeElement, "keydown", { key: "ArrowUp" });
  assert.equal(document.activeElement, items()[1], "the arrow keys move in it");
  // While it is open, the view isn't drawn again under it; it is once it closes. Escape closes
  // it, not the dialog, and the focus goes back to Priority. (Plan 805 is raised to high
  // meanwhile, then back to low.)
  const drawn = box.querySelector(".pv-nodes");
  const tidy = () => cardIn(box, "plan:805").querySelector('text[data-role="priority"]').textContent;
  const raised = queued();
  for (const t of raised.tasks.filter((t) => t.plan === 805)) t.plan_run = { ...t.plan_run, priority: "high" };
  sends(raised, 805);
  assert.deepEqual([box.querySelector(".pv-nodes"), tidy()], [drawn, "Low priority"], "not drawn under the open menu");
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(menu() === null && dialog.open, "closed, the dialog open");
  assert.equal(tidy(), "High priority", "drawn again once it closed");
  sends(queued(), 805);
  assert.equal(tidy(), "Low priority");
  assert.deepEqual([document.activeElement, button().getAttribute("aria-expanded")], [button(), "false"]);
  // Choosing the plan's own priority sends nothing.
  await fire(button(), "click");
  await fire(items()[2], "click");
  await settle();
  assert.deepEqual([requests, menu()], [[], null]);
  assert.equal(document.activeElement, button());

  // Choosing another sends POST /api/plans/802/priority, says Saving… on Priority there and on its
  // card in Tasks while it runs, and the agent's answer over the view, the focus on Priority.
  const message = "Plan 802's priority is now urgent (was normal): its work that waits for room starts in that order; its steps that run go on.";
  answer = () => ({ message, priority: "urgent" });
  gate = closedGate();
  await fire(button(), "click");
  // The click waits for the agent's answer, so it is awaited once the gate opens.
  const chosen = fire(items()[0], "click");
  await settle();
  assert.deepEqual(requests, [{ url: "/api/plans/802/priority", method: "POST", body: '{"priority":"urgent"}' }]);
  assert.deepEqual(buttonOf(button()), ["Saving…", "Saving priority for plan 802…", "true"]);
  const inTasks = () => tasksCard(802).querySelector("#plan-priority-802");
  assert.deepEqual([inTasks().textContent, inTasks().disabled, inTasks().getAttribute("aria-label")], ["Saving…", true, "Saving priority for plan 802"]);
  assert.equal(document.activeElement, button());
  await fire(button(), "click");
  assert.equal(menu(), null, "it opens no menu while it saves");
  gate.open();
  gate = null;
  await chosen;
  await settle();
  assert.deepEqual([said.textContent, $("#plans-error").textContent], [message, ""]);
  assert.deepEqual(buttonOf(button()), ["Priority", "Priority for plan 802", null]);
  assert.equal(inTasks().textContent, "Priority");
  assert.equal(document.activeElement, button());
  // The agent sends the plan at urgent: its card says so on a pill, and its menu checks it.
  sends(queuedAt("urgent"), 802);
  assert.equal(cardIn(box, "plan:802").querySelector(".pv-badge").getAttribute("data-priority"), "urgent");
  await fire(button(), "click");
  assert.deepEqual(items().map(choice), ["*Urgent", "High", "Normal", "Low"]);
  // A refusal shows over the view, in the agent's words.
  answer = () => {
    throw new Error("plan 802 isn't running here");
  };
  await fire(items()[1], "click");
  await settle();
  assert.deepEqual([$("#plans-error").textContent, said.textContent], ["plan 802 isn't running here", ""]);
  assert.equal(document.activeElement, button());
  await fire(document.activeElement, "keydown", { key: "Escape" });
  assert.ok(!dialog.open);
  requests.length = 0;
}

const sections = {
  plans: plansCases, arrows: arrowsCases, holds: holdsCases, peers: peersCases,
  cards: cardsCases, labels: labelsCases, flagged: flaggedCases, row: rowCases, offline: offlineCases, inplace: inPlaceCases,
  places: placesCases, sizes: sizesCases, keys: keysCases,
  open: openCases, pause: pauseCases, start: startCases, live: liveCases, reach: reachCases,
  priority: priorityCases, queue: queueCases, order: orderCases, menu: priorityMenuCases,
};
const section = process.argv[2];
assert.ok(sections[section], `say which section to run: ${Object.keys(sections).join(", ")}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
