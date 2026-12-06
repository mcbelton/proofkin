// Cases for the plan graph (ui/plan-graph.js), run by tests/ui.rs, one section at a time:
// `text`: a plan's text gives the expected nodes, arrows and layers; `large`: a 30-step plan
// lays out without overlapping nodes; `live`: a running plan's statuses show on its nodes;
// `keys`: keyboard focus, the arrow keys, the table and the plan check's problems, on the
// small fake page of tests/fake-page.cjs. Each prints "ok: <section>".
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, document, fire } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = { document, setTimeout, clearTimeout, console };
vm.createContext(sandbox);
for (const file of ["plan-text.js", "plan-graph.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const G = vm.runInContext("planGraph", sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));
const arrows = (graph) => plain(graph.edges.map((e) => `${e.from}->${e.to}${e.kind === "apply" ? " (apply)" : ""}`));

function textCases() {
  const text = [
    "model: gpt-5.1",
    "claim: C-1 It works",
    "design @alice:app Write the design",
    "impl after design @bob:app model=claude-sonnet-5.5 verify=test,lint claims=C-1 Build it",
    "review after impl #qa:app apply=impl verify=test Check it",
    "docs after design @carol Write the docs",
    "lead after design team @dana Hand it to the team",
    "ok after review,docs approve @me Sign it off",
    "ship after ok pr @bob:app Open the pull request",
    "again after ok,impl @bob:app apply=impl Build on it",
  ].join("\n");
  const graph = G.fromText(text);
  assert.deepEqual(plain(graph.nodes.map((n) => [n.id, n.kind, n.target, n.model, n.checks])), [
    ["design", "model", "@alice:app", "gpt-5.1", []],
    ["impl", "model", "@bob:app", "claude-sonnet-5.5", ["test", "lint"]],
    ["review", "squad", "#qa:app", "gpt-5.1", ["test"]],
    ["docs", "model", "@carol", "gpt-5.1", []],
    // A team step, a sign-off and a pull request step run no model of the plan's.
    ["lead", "team", "@dana", null, []],
    ["ok", "approval", "@me", null, []],
    ["ship", "pr", "@bob:app", null, []],
    ["again", "model", "@bob:app", "gpt-5.1", []],
  ]);
  // Each after is an arrow; an apply of a step it runs after is that arrow, dashed.
  assert.deepEqual(arrows(graph), [
    "design->impl", "impl->review (apply)", "design->docs", "design->lead",
    "review->ok", "docs->ok", "ok->ship", "ok->again", "impl->again (apply)",
  ]);
  const laid = G.layout(graph);
  // Left to right in layers: the steps that can run at once share a column.
  assert.deepEqual(plain(laid.layers), [["design"], ["impl", "docs", "lead"], ["review"], ["ok"], ["ship", "again"]]);
  const at = new Map(laid.nodes.map((n) => [n.id, n]));
  for (const e of laid.edges) {
    assert.ok(at.get(e.to).x > at.get(e.from).x + at.get(e.from).w, `${e.from}->${e.to} points right`);
    assert.match(e.path, /^M[\d.]+ [\d.]+ C/);
  }
  // A column sits by the steps it runs after: review after impl, not after the ones below it.
  assert.equal(at.get("impl").row, 0);
  assert.ok(at.get("review").y < at.get("docs").y + at.get("docs").h);

  // An apply of a step further back than the ones it runs after has its own arrow.
  const far = G.fromText("a @w:app do\nb after a @w:app do more\nc after b @w:app apply=a check");
  assert.deepEqual(arrows(far), ["a->b", "b->c", "a->c (apply)"]);
  assert.deepEqual(plain(G.layout(far).layers), [["a"], ["b"], ["c"]]);

  // Microsoft 365 and availability steps, unnamed steps, and after a step that isn't there.
  const odd = G.fromText("ask @workiq What changed?\noffline @bob now\nnotes after ask,ghost @carol Write it up");
  assert.deepEqual(plain(odd.nodes.map((n) => [n.id, n.kind])), [["ask", "workiq"], ["step1", "availability"], ["notes", "model"]]);
  assert.deepEqual(arrows(odd), ["ask->notes"]);

  // A cycle (the plan check refuses it) still lays out, every node once.
  const cycle = G.layout(G.fromText("a after b @w do\nb after a @w do"));
  assert.deepEqual(plain(cycle.nodes.map((n) => n.id)).sort(), ["a", "b"]);
  assert.ok(cycle.height > 0 && cycle.width > 0);

  // A playbook's plan, with its {{var}} parts filled in by name, draws too.
  const sdlc = fs.readFileSync(path.join(__dirname, "..", "playbooks", "sdlc.plan"), "utf8").replace(/\{\{(\w+)\}\}/g, "$1");
  const playbook = G.fromText(sdlc);
  assert.equal(playbook.nodes.length, 9);
  assert.ok(arrows(playbook).includes("impl->verify (apply)"));
  assert.equal(playbook.nodes.find((n) => n.id === "release").kind, "approval");
}

const overlap = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

function largeCases() {
  // 30 steps: a wide fan-out, chains, joins and applies.
  const lines = ["s1 @w:app start"];
  for (let i = 2; i <= 30; i++) {
    const after = i <= 12 ? ["s1"] : [`s${i - 11}`, `s${i - 10}`].filter((s) => Number(s.slice(1)) < i);
    const apply = i % 5 === 0 ? ` apply=${after[0]}` : "";
    lines.push(`s${i} after ${after.join(",")} ${i % 7 === 0 ? "#qa:app" : "@w:app"}${apply} step ${i}`);
  }
  const graph = G.fromText(lines.join("\n"));
  assert.equal(graph.nodes.length, 30);
  const laid = G.layout(graph);
  assert.equal(laid.nodes.length, 30);
  for (const [i, a] of laid.nodes.entries()) {
    for (const b of laid.nodes.slice(i + 1)) assert.ok(!overlap(a, b), `steps ${a.id} and ${b.id} overlap`);
    assert.ok(a.x >= 0 && a.y >= 0 && a.x + a.w <= laid.width && a.y + a.h <= laid.height, `step ${a.id} is inside the drawing`);
  }
  // No arrow inside a column: its steps can run at once.
  const layer = new Map(laid.nodes.map((n) => [n.id, n.layer]));
  for (const e of laid.edges) assert.ok(layer.get(e.to) > layer.get(e.from), `${e.from}->${e.to} goes to a later column`);
  assert.equal(laid.layers.flat().length, 30);
  assert.equal(laid.layers[1].length, 11, "the fan-out shares one column");
  // Drawn, each node has its place and every arrow is drawn.
  const box = new Element("div");
  document.body.append(box);
  G.show(box, graph, { label: "Big plan" });
  assert.equal(box.querySelectorAll(".pg-node").length, 30);
  assert.equal(box.querySelectorAll(".pg-edge").length, laid.edges.length + 2, "an arrow each, and two in the legend");
  assert.match(box.querySelector(".pg-svg").getAttribute("aria-label"), /^Big plan: 30 steps in \d+ columns$/);
  box.remove();
}

/// Tasks as GET /api/tasks gives a running plan's steps.
const task = (id, step, status, more = {}) => ({
  id, plan: 1, step, status, target: "@bob:app", prompt: `do ${step}`, provider: "copilot", started_ms: 1, ...more,
});

function liveTasks() {
  return [
    task(2, "design", "done", { model: "claude-sonnet-5.5", shape: { checks: ["test"] }, issue: { number: 7, url: "https://github.com/o/r/issues/7" } }),
    task(3, "impl", "running", { after: ["design"], progress: { phase: "running", text: "editing src/lib.rs" }, shape: { model: "gpt-5.1", checks: ["test", "lint"] } }),
    task(4, "review", "waiting", { after: ["impl"], squad: "qa", target: "qa1", shape: { apply: "impl" } }),
    task(5, "night", "waiting", { after: ["design"], progress: { phase: "peer_paused", text: "bob is paused" } }),
    task(6, "ok", "failed", { after: ["review"], approval: true, target: "me" }),
    task(7, "ship", "skipped", { after: ["ok"], pull_request: true, pull: { number: 12, url: "https://github.com/o/r/pull/12" } }),
    task(8, "lead", "cancelled", { after: ["design"], team_step: true, target: "dana" }),
    task(9, "gh", "running", { after: ["design"], progress: { phase: "pull_request", waiting: "github", text: "waiting for CI" } }),
    task(10, "late", "failed", { after: ["ship"] }),
  ];
}

function liveCases() {
  const graph = G.fromTasks(liveTasks(), { resumedIn: (t) => (t.step === "late" ? 20 : null) });
  assert.deepEqual(plain(graph.nodes.map((n) => [n.id, n.kind, n.status, n.activity])), [
    ["design", "model", "done", null],
    ["impl", "model", "running", "editing src/lib.rs"],
    ["review", "squad", "waiting", null],
    ["night", "model", "paused", "bob is paused"],
    ["ok", "approval", "failed", null],
    ["ship", "pr", "skipped", null],
    ["lead", "team", "cancelled", null],
    // Running, but only waiting for GitHub: waiting, as its card says.
    ["gh", "model", "waiting", "waiting for CI"],
    // Failed here and run again by the plan that resumes it.
    ["late", "model", "resumed", null],
  ]);
  assert.deepEqual(arrows(graph), ["design->impl", "impl->review (apply)", "design->night", "review->ok", "ok->ship", "design->lead", "design->gh", "ship->late"]);
  assert.equal(graph.nodes[1].model, "gpt-5.1", "the model it asks for, until one did the work");
  assert.equal(graph.nodes[0].model, "claude-sonnet-5.5", "the model that did the work");

  const box = new Element("div");
  document.body.append(box);
  const activated = [];
  G.show(box, graph, { label: "Plan 1", onActivate: (n) => activated.push(n.task), actionLabel: "Show its task" });
  const node = (id) => box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === id);
  // Each node's status: on it, in its accessible name, and in its words.
  const expected = {
    design: "Done", impl: "Running: editing src/lib.rs", review: "Waiting", night: "Paused: bob is paused",
    ok: "Failed", ship: "Skipped", lead: "Cancelled", gh: "Waiting: waiting for CI", late: "Resumed in plan 20",
  };
  for (const [id, words] of Object.entries(expected)) {
    const g = node(id);
    assert.equal(g.getAttribute("data-status"), graph.nodes.find((n) => n.id === id).status);
    assert.ok(g.getAttribute("aria-label").includes(`, ${words}`), `${id}: ${g.getAttribute("aria-label")}`);
    assert.equal(g.getAttribute("role"), "button");
    assert.ok(g.getAttribute("aria-label").endsWith(". Show its task"));
    assert.ok(g.querySelectorAll("text").some((t) => t.textContent === words || words.startsWith(t.textContent.replace(/…$/, ""))), `${id} shows ${words}`);
  }
  assert.match(node("impl").getAttribute("aria-label"), /^Step impl, Model step on @bob:app, Running: editing src\/lib\.rs, model gpt-5\.1, checks test, lint, after design\. Show its task$/);
  assert.match(node("review").getAttribute("aria-label"), /Squad step on #qa \(qa1\).*applies the work of impl/);
  // Its issue and pull request link out, each in a new tab.
  const links = box.querySelectorAll(".pg-nodes a");
  assert.deepEqual(links.map((a) => [a.getAttribute("href"), a.getAttribute("target"), a.textContent]), [
    ["https://github.com/o/r/issues/7", "_blank", "Issue #7"],
    ["https://github.com/o/r/pull/12", "_blank", "PR #12"],
  ]);
  assert.equal(links[1].getAttribute("aria-label"), "Step ship's pull request, #12 (opens a new tab)");
  // The legend names the statuses it shows.
  const legend = box.querySelector(".pg-legend").textContent;
  for (const word of ["Done", "Running", "Waiting", "Paused", "Failed", "Skipped", "Cancelled", "Resumed", "apply"]) {
    assert.ok(legend.includes(word), `the legend says ${word}`);
  }

  // Live: drawn again as the steps move on, focus stays on its step and the view stays.
  node("impl").focus();
  const moved = liveTasks();
  moved[1] = { ...moved[1], status: "done", progress: undefined, model: "gpt-5.1" };
  moved[2] = { ...moved[2], status: "running", progress: { phase: "checking", text: "running test" } };
  G.show(box, G.fromTasks(moved), { label: "Plan 1", onActivate: (n) => activated.push(n.task) });
  assert.equal(box.querySelectorAll(".pg").length, 1, "drawn again in place");
  assert.equal(document.activeElement, node("impl"));
  assert.equal(node("impl").getAttribute("data-status"), "done");
  assert.ok(node("review").getAttribute("aria-label").includes(", Running: running test"));
  // Enter or a click shows the step's task.
  fire(node("review"), "keydown", { key: "Enter" });
  fire(node("ok").querySelector("text"), "click");
  assert.deepEqual(activated, [4, 6]);

  // A saved run's steps (GET /api/runs/ID's graph) draw the same way.
  const run = G.fromSteps([
    { id: "impl", kind: "model", target: "@bob:app", status: "done", checks: ["test"], issue: { number: 3, url: "https://github.com/o/r/issues/3" } },
    { id: "review", kind: "squad", target: "#qa:app", status: "failed", after: ["impl"], apply: "impl" },
  ]);
  assert.deepEqual(arrows(run), ["impl->review (apply)"]);
  G.show(box, run, { label: "Run" });
  assert.ok(node("review").getAttribute("aria-label").includes(", Failed"));
  assert.equal(node("review").getAttribute("role"), "img", "nothing to do on a step of a saved run");
  box.remove();
}

async function keyCases() {
  const text = "a @w:app one\nb after a @w:app two\nc after a @w:app three\nd after b,c approve @me four\ne after d pr @w:app five";
  const box = new Element("div");
  document.body.append(box);
  const went = [];
  const problems = [
    { step: "c", error: true, message: "line 3: no peer w" },
    { step: "e", error: false, message: "line 5: no reviewers" },
    { step: null, error: true, message: "the plan has no claims" },
  ];
  G.show(box, G.fromText(text), { label: "Plan", problems, onActivate: (n) => went.push(n.id), actionLabel: "Go to its line" });
  const nodes = box.querySelectorAll(".pg-node");
  // Tab goes through the steps in plan order.
  assert.deepEqual(nodes.map((g) => [g.getAttribute("data-step"), g.getAttribute("tabindex")]),
    [["a", "0"], ["b", "0"], ["c", "0"], ["d", "0"], ["e", "0"]]);
  const at = (id) => nodes.find((g) => g.getAttribute("data-step") === id);
  const press = async (key) => {
    const event = await fire(document.activeElement, "keydown", { key });
    return document.activeElement.getAttribute("data-step") ?? event.defaultPrevented;
  };
  at("a").focus();
  // The arrow keys follow the arrows: right along one, left back, up and down in a column.
  assert.equal(await press("ArrowRight"), "b");
  assert.equal(await press("ArrowDown"), "c");
  assert.equal(await press("ArrowDown"), "c", "nothing below the last in a column");
  assert.equal(await press("ArrowUp"), "b");
  assert.equal(await press("ArrowRight"), "d");
  assert.equal(await press("ArrowLeft"), "b", "back along the arrow nearest its row");
  assert.equal(await press("End"), "e");
  assert.equal(await press("ArrowRight"), "e", "nothing after the last step");
  assert.equal(await press("Home"), "a");
  await press("Enter");
  assert.deepEqual(went, ["a"]);
  // + and - zoom, 0 fits: the view box changes and comes back.
  const svgEl = box.querySelector(".pg-svg");
  const fitted = svgEl.getAttribute("viewBox");
  await press("+");
  assert.notEqual(svgEl.getAttribute("viewBox"), fitted);
  await press("0");
  assert.equal(svgEl.getAttribute("viewBox"), fitted);
  await fire(box.querySelector(".pg-zoom").querySelectorAll("button")[1], "click");
  assert.notEqual(svgEl.getAttribute("viewBox"), fitted);
  await fire(box.querySelector(".pg-zoom").querySelectorAll("button")[2], "click");
  assert.equal(svgEl.getAttribute("viewBox"), fitted);

  // The plan check's problems are marked on their steps, in their accessible names.
  assert.equal(at("c").getAttribute("data-problem"), "error");
  assert.equal(at("e").getAttribute("data-problem"), "warning");
  assert.equal(at("a").getAttribute("data-problem"), null);
  assert.match(at("c").getAttribute("aria-label"), /, error: line 3: no peer w\. Go to its line$/);
  assert.ok(box.querySelector(".pg-legend").textContent.includes("A problem the plan check found"));

  // The table lists the same steps, in plan order, with what each does.
  const radios = box.querySelectorAll('[role="radio"]');
  assert.deepEqual(radios.map((r) => [r.textContent, r.getAttribute("aria-checked")]), [["Graph", "true"], ["Table", "false"]]);
  radios[0].focus();
  await fire(radios[0], "keydown", { key: "ArrowRight" });
  assert.equal(document.activeElement, radios[1]);
  assert.equal(radios[1].getAttribute("aria-checked"), "true");
  assert.ok(box.querySelector(".pg-canvas").hidden && !box.querySelector(".pg-table-box").hidden);
  const rows = box.querySelectorAll(".pg-table tbody tr");
  assert.deepEqual(rows.map((r) => r.children.map((c) => c.textContent).slice(0, 8)), [
    ["a", "Model step", "@w:app", "—", "—", "—", "—", "—"],
    ["b", "Model step", "@w:app", "a", "—", "—", "—", "—"],
    ["c", "Model step", "@w:app", "a", "—", "—", "—", "Error: line 3: no peer w"],
    ["d", "Approval", "@me", "b, c", "—", "—", "—", "—"],
    ["e", "Pull request step", "@w:app", "d", "—", "—", "—", "Warning: line 5: no reviewers"],
  ]);
  assert.deepEqual(box.querySelectorAll(".pg-table thead th").map((h) => h.textContent),
    ["Step", "Kind", "Runs on", "After", "Applies", "Model", "Checks", "Problems", "Links"]);
  await fire(rows[3].querySelector("button"), "click");
  assert.deepEqual(went, ["a", "d"]);
  assert.equal(rows[3].querySelector("button").getAttribute("aria-label"), "Go to its line: step d");
  // Drawn again, it stays on the table.
  G.show(box, G.fromText(`${text}\nf after e @w:app six`), { label: "Plan" });
  assert.equal(box.querySelectorAll(".pg-table tbody tr").length, 6);
  assert.ok(box.querySelector(".pg-canvas").hidden);
  // Back on the graph; the first step takes focus.
  await fire(box.querySelectorAll('[role="radio"]')[0], "click");
  assert.ok(G.focusFirst(box));
  assert.equal(document.activeElement.getAttribute("data-step"), "a");
  box.remove();
}

// #1168: no label in the graph is outlined. Each text element's stroke, worked out from
// ui/app.css (the most specific rule that matches it or, inherited, its nearest ancestor), is none.
function labelCases() {
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const strokes = [];
  for (const [, sels, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    const m = body.match(/(?:^|;)\s*stroke\s*:\s*([^;]+)/);
    if (!m) continue;
    for (const sel of sels.split(",").map((s) => s.trim())) {
      // Rules for states (:hover, :focus) and attributes don't touch text in this check.
      if (/[:[@]/.test(sel)) continue;
      const spec = (sel.match(/\.[\w-]+/g) ?? []).length * 10 + (sel.match(/(^|\s)[a-z]+/g) ?? []).length;
      strokes.push({ sel, spec, value: m[1].trim(), order: strokes.length });
    }
  }
  const strokeOf = (el) => {
    for (let n = el; n instanceof Element; n = n.parentNode) {
      const hit = strokes.filter((r) => n.matches(r.sel)).sort((a, b) => a.spec - b.spec || a.order - b.order).pop();
      if (hit) return [hit.value, hit.sel];
    }
    return ["none", "(initial)"];
  };
  const text = "a @w:app model=gpt-5.1 verify=test one\nb after a @w:app apply=a two\nc after b approve @me three";
  const box = new Element("div");
  document.body.append(box);
  const graph = G.fromText(text);
  graph.nodes[0].issue = { number: 7, url: "https://github.com/o/r/issues/7" };
  const problems = [{ step: "b", error: true, message: "line 2: no peer w" }];
  G.show(box, graph, { label: "Plan", problems, marks: { a: "added", c: "changed" } });
  const texts = box.querySelectorAll(".pg-svg text");
  const classes = new Set(texts.map((t) => t.getAttribute("class")).filter(Boolean));
  for (const c of ["pg-name", "pg-line", "pg-mark"]) assert.ok(classes.has(c), `no ${c} label drawn`);
  assert.ok(box.querySelector(".pg-link text"), "no issue link drawn");
  assert.ok(box.querySelector(".pg-badge text"), "no problem badge drawn");
  assert.ok(box.querySelector(".pg-edge-label text"), "no apply label drawn");
  for (const t of texts) {
    const [value, sel] = strokeOf(t);
    assert.equal(value, "none", `"${t.textContent}" (${t.getAttribute("class") ?? t.parentNode.getAttribute("class")}) is outlined by ${sel}`);
  }
  // The boxes keep their outline.
  assert.notEqual(strokeOf(box.querySelector(".pg-box"))[0], "none");
  box.remove();
}

const sections = { text: textCases, large: largeCases, live: liveCases, keys: keyCases, labels: labelCases };
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
