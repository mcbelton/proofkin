// Cases for the plan graph (ui/plan-graph.js), drawn from the plan view's layout
// (ui/plan-layout.js, #1399), run by tests/ui.rs one section at a time in node: the scripts
// are loaded after app.js's functions (tests/app-loader.cjs), as the page loads them, on the
// small fake page of tests/fake-page.cjs, where text is measured at a fixed width per
// character (planGraph.measure). Each prints "ok: <section>".
// - `text`: a plan's text gives the expected nodes and arrows, its parts and layers, and the
//   arrows no other path implies;
// - `large`: a 30-step plan is drawn at 100%, never shrunk, its cards apart, growing downward;
// - `live`: a running plan's statuses on its cards (an icon, a stripe and words) and in their
//   accessible names, its parts' headers and its links, each named with what it shows first
//   (WCAG 2.5.3); drawn again, focus stays on its step or link;
// - `keys`: keyboard focus, the arrow keys, zoom never under 100%, the plan check's problems
//   and the table;
// - `labels`: no text in the drawing is outlined;
// - `wrap`: plan 698's shape: Tab in plan order, the arrow keys across wrapped rows and into the
//   next part, Enter opening a step's task, part headers that fold, Expand all, and the headers
//   of a plan that moved on (progress, pull requests and how they stand);
// - `implied`: plan 668's shape: a hovered or focused step's implied arrows shown and listed,
//   the steps it waits for and that wait for it lit, and Show every dependency;
// - `whole`: no card cuts its name or its kind and who runs it, at any width;
// - `status`: a running plan's cards say where each step runs or ran, its attempt, how long it
//   has run (kept up as time passes) or took, what it is doing now, and why it failed;
// - `waits`: a waiting step's card says what it waits for, for each kind of wait;
// - `pulls`: a pull request step's card says how its pull request stands;
// - `details`: what each step does (the first sentence of its task on two lines, the whole
//   task on hover or focus), its checks, its model and effort, and each card as tall as its
//   lines, nothing cut, at any width;
// - `fit`: the drawing is no taller than its cards and arrows and its margin (#1395): a one-row
//   plan's is as tall as its row; its canvas is told how tall the drawing is;
// - `tick`: as the clock moves on, a running step's time changes on its card in place (#2332),
//   every element of the drawing kept, and only the view that shows (the graph or the table) is
//   drawn, the other as it shows;
// - `unaffected`: a check signed as not affected by its step's change shows as such, with why,
//   on a line of its own, and a forced check as passed or failed (#2884).
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, fire } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
// A running plan's graph has the summary strip (ui/plan-summary.js) over it, built with
// app.js's el() and saying when it started with stamp().
const sandbox = loadApp({ document, Node, setTimeout, clearTimeout, console });
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-graph.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const G = vm.runInContext("planGraph", sandbox);
const L = vm.runInContext("planLayout", sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));
const arrows = (graph) => plain(graph.edges.map((e) => `${e.from}->${e.to}${e.kind === "apply" ? " (apply)" : ""}`));

/// A box on the fake page to draw a graph in, `width` CSS pixels wide (760 when not given:
/// the graph's own width while its view can't be measured).
function boxOf(width) {
  const box = new Element("div");
  if (width) box.clientWidth = width;
  document.body.append(box);
  return box;
}
const nodeIn = (box, id) => box.querySelectorAll(".pg-node").find((g) => g.getAttribute("data-step") === id);
const toggleIn = (box, key) => box.querySelectorAll(".pg-part-toggle").find((t) => t.getAttribute("data-part") === key);
/// Presses `key` where the focus is: the step it is on then, or whether the page took the key.
const press = async (key) => {
  const event = await fire(document.activeElement, "keydown", { key });
  return document.activeElement.getAttribute("data-step") ?? event.defaultPrevented;
};
/// Where Tab goes in `box`'s drawing, in order: a step by its name, a part's header as
/// part:<key>, a link by its text.
const tabStops = (box) => box.querySelectorAll('.pg-svg [tabindex="0"], .pg-svg a').map((el) => el.getAttribute("data-step")
  ?? (el.getAttribute("data-part") ? `part:${el.getAttribute("data-part")}` : `link:${el.textContent}`));
/// Text as axe's label-content-name-mismatch check compares a control's name with what it
/// shows (WCAG 2.5.3): lowercase, without the punctuation it leaves out, its spaces single.
const axeWords = (text) => String(text ?? "").toLowerCase()
  .replace(/[\u2000-\u206F\u2E00-\u2E7F\\'!"#$%&£¢¥§€()*+,\-.\/:;<=>?@\[\]^_`{|}~±]/g, "")
  .replace(/\s+/g, " ").trim();
/// What `node` shows a screen reader, as that check reads it: its text, each SVG text element's
/// apart from the next, without what is aria-hidden (a card's icon).
const shownText = (node) => {
  if (!(node instanceof Element)) return node.textContent;
  if (node.getAttribute("aria-hidden") === "true") return "";
  const text = node.childNodes.map(shownText).join("");
  return node.localName === "text" ? ` ${text} ` : text;
};
/// Each card, part header and link drawn in `box`, and each link of its table, has in its name
/// the text it shows (WCAG 2.5.3); `at` names the case. Read as above, and as one string, the
/// strictest way such a check may read it: all of its text, aria-hidden or not, its SVG text
/// elements apart only where the page has a space between them. Every card passed the first
/// reading, yet the UX check's axe flagged each one (#1676); read the second way, each began
/// with its task's desc and ran its lines together.
function namedAsShown(box, at) {
  for (const el of box.querySelectorAll(".pg-node, .pg-part-toggle, .pg-nodes a, .pg-table a")) {
    const name = el.getAttribute("aria-label");
    for (const shown of [shownText(el), el.textContent]) {
      assert.ok(axeWords(name).includes(axeWords(shown)), `${at}: "${name}" has what it shows in it, "${shown.trim()}"`);
    }
  }
}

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
  // Each after is an arrow; an apply of a step it runs after is that arrow, an apply one.
  assert.deepEqual(arrows(graph), [
    "design->impl", "impl->review (apply)", "design->docs", "design->lead",
    "review->ok", "docs->ok", "ok->ship", "ok->again", "impl->again (apply)",
  ]);
  // Laid out for the plan view: its pull request step with the steps that lead to it is a
  // part, the steps after it another; in a part, layers left to right, the steps that can run
  // at once stacked in one.
  const laid = G.layout(graph, { width: 1440 });
  assert.deepEqual(plain(laid.parts.map((p) => [p.pr, p.layers])), [
    ["ship", [["design"], ["impl", "docs"], ["review"], ["ok"], ["ship"]]],
    [null, [["lead", "again"]]],
  ]);
  // Only the arrows no other path implies, solid where a step builds on another's work and
  // dotted where it only runs after it: again builds on impl's work through review and ok.
  assert.deepEqual(plain(laid.arrows.map((a) => `${a.from}->${a.to} ${a.style}`)), [
    "design->impl dotted", "impl->review solid", "design->docs dotted", "design->lead dotted",
    "review->ok dotted", "docs->ok dotted", "ok->ship dotted", "ok->again dotted",
  ]);
  assert.deepEqual(plain(laid.implied.map((l) => l.text)), ["again builds on impl's work: implied by impl → review → ok → again"]);
  // Each card says its kind and who runs it.
  const kindOf = (id) => plain(laid.cards.find((c) => c.id === id).lines.filter((l) => l.role === "kind").map((l) => l.text));
  assert.deepEqual([kindOf("review"), kindOf("ok")], [["Squad step · #qa:app"], ["Approval · @me"]]);

  // An apply of a step further back than the ones it runs after has its own arrow.
  const far = G.fromText("a @w:app do\nb after a @w:app do more\nc after b @w:app apply=a check");
  assert.deepEqual(arrows(far), ["a->b", "b->c", "a->c (apply)"]);
  const farLaid = G.layout(far);
  assert.deepEqual(plain(farLaid.parts[0].layers), [["a"], ["b"], ["c"]]);
  assert.deepEqual(plain(farLaid.implied.map((l) => l.text)), ["c builds on a's work: implied by a → b → c"]);

  // Microsoft 365 and availability steps, unnamed steps, and after a step that isn't there.
  const odd = G.fromText("ask @workiq What changed?\noffline @bob now\nnotes after ask,ghost @carol Write it up");
  assert.deepEqual(plain(odd.nodes.map((n) => [n.id, n.kind])), [["ask", "workiq"], ["step1", "availability"], ["notes", "model"]]);
  assert.deepEqual(arrows(odd), ["ask->notes"]);

  // A cycle (the plan check refuses it) still lays out, every step once, the link that
  // closes it set apart.
  const cycle = G.layout(G.fromText("a after b @w do\nb after a @w do"));
  assert.deepEqual(plain(cycle.cards.map((c) => c.id)), ["a", "b"]);
  assert.deepEqual(plain(cycle.back), [{ from: "b", to: "a", kind: "after" }]);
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
  const box = boxOf(760);
  const laid = G.show(box, graph, { label: "Big plan" });
  // At 100%, never shrunk: as wide as its view, growing downward to scroll.
  assert.equal(laid.scale, 1);
  assert.equal(laid.cards.length, 30);
  assert.equal(laid.parts[0].layers[1].length, 11, "the fan-out shares one layer");
  const svgEl = box.querySelector(".pg-svg");
  assert.deepEqual([svgEl.getAttribute("width"), svgEl.getAttribute("height"), svgEl.getAttribute("viewBox")],
    ["760", String(laid.height), `0 0 760 ${laid.height}`]);
  assert.ok(laid.height > laid.width, `a long plan grows downward: ${laid.height} px`);
  for (const [i, a] of laid.cards.entries()) {
    for (const b of laid.cards.slice(i + 1)) assert.ok(!overlap(a, b), `steps ${a.id} and ${b.id} overlap`);
    assert.ok(a.x >= 0 && a.y >= 0 && a.x + a.w <= laid.width && a.y + a.h <= laid.height, `step ${a.id} is inside the drawing`);
  }
  // Drawn: a card each, each arrow the layout draws, and no text under 12 px.
  assert.equal(box.querySelectorAll(".pg-node").length, 30);
  assert.equal(box.querySelectorAll(".pg-edges .pg-edge").length, laid.arrows.filter((a) => a.d).length);
  assert.ok(box.querySelectorAll(".pg-svg text").every((t) => Number(t.getAttribute("font-size")) >= 12), "no text under 12 px");
  assert.equal(svgEl.getAttribute("aria-label"), "Big plan: 30 steps");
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

  const box = boxOf();
  const activated = [];
  G.show(box, graph, { label: "Plan 1", onActivate: (n) => activated.push(n.task), actionLabel: "Show its task" });
  const node = (id) => nodeIn(box, id);
  // Each card's status: on it as an icon, a stripe and words (never color alone), and in its
  // accessible name in words, with what it is doing; a waiting step says what it waits for.
  const expected = {
    design: ["Done", "Done"], impl: ["Running", "Running, editing src/lib.rs"],
    review: ["Waiting for impl to finish", "Waiting for impl to finish"],
    night: ["Paused", "Paused, bob is paused"], ok: ["Failed", "Failed"], ship: ["Skipped", "Skipped"],
    lead: ["Cancelled", "Cancelled"], gh: ["Waiting on GitHub", "Waiting on GitHub, waiting for CI"],
    late: ["Resumed in plan 20", "Resumed in plan 20"],
  };
  for (const [id, [word, words]] of Object.entries(expected)) {
    const g = node(id);
    const status = graph.nodes.find((n) => n.id === id).status;
    assert.equal(g.getAttribute("data-status"), status);
    assert.equal(g.querySelectorAll('text[data-role="status"]').map((t) => t.textContent).join(" "), word, `${id} says ${word}`);
    assert.equal(g.querySelector(".pg-icon").getAttribute("data-status"), status, `${id} has its status's icon`);
    assert.ok(g.querySelector(".pg-bar"), `${id} has its status's stripe`);
    assert.ok(g.getAttribute("aria-label").includes(`, ${words}`), `${id}: ${g.getAttribute("aria-label")}`);
    assert.equal(g.getAttribute("role"), "button");
    assert.ok(g.getAttribute("aria-label").endsWith(". Show its task"));
  }
  // Its name starts with what its card says, as drawn (WCAG 2.5.3), then what only its arrows
  // show; so does each part header's and link's.
  assert.match(node("impl").getAttribute("aria-label"), /^impl, do impl, Model step · @bob:app, Running, editing src\/lib\.rs, Checks: test, lint, Model gpt-5\.1, after design\. Show its task$/);
  assert.match(node("review").getAttribute("aria-label"), /Squad step · #qa \(qa1\).*applies the work of impl/);
  namedAsShown(box, "live");
  // Its kind and who runs it, on the card.
  assert.deepEqual(node("review").querySelectorAll('text[data-role="kind"]').map((t) => t.textContent), ["Squad step · #qa (qa1)"]);
  // Two parts: the pull request step ship with the steps that lead to it, and the steps after
  // it. Each header says its number and title, its progress, and its pull request; both parts
  // run, so both are open.
  assert.deepEqual(box.querySelectorAll(".pg-part-toggle").map((t) => [t.getAttribute("data-part"), t.getAttribute("aria-expanded"), t.getAttribute("aria-label")]), [
    ["ship", "true", "Part 1 of 2 · do ship, 1/5 done · 1 running · 1 failed, Pull request #12"],
    ["*", "true", "Part 2 of 2 · after the last pull request, 0/4 done · after part 1"],
  ]);
  assert.deepEqual(box.querySelectorAll(".pg-part").map((p) => p.querySelectorAll("text").map((t) => t.textContent)), [
    ["Part 1 of 2 · do ship", "1/5 done · 1 running · 1 failed", "Pull request #12"],
    ["Part 2 of 2 · after the last pull request", "0/4 done · after part 1"],
  ]);
  // Its issue and pull request link out, each in a new tab: a part's from its header, a step's
  // from its card.
  const links = box.querySelectorAll(".pg-nodes a");
  assert.deepEqual(links.map((a) => [a.getAttribute("href"), a.getAttribute("target"), a.textContent]), [
    ["https://github.com/o/r/pull/12", "_blank", "Pull request #12"],
    ["https://github.com/o/r/issues/7", "_blank", "Issue #7"],
    ["https://github.com/o/r/pull/12", "_blank", "PR #12"],
  ]);
  assert.equal(links[0].getAttribute("aria-label"), "Pull request #12: part 1's pull request (opens a new tab)");
  assert.equal(links[2].getAttribute("aria-label"), "PR #12: step ship's pull request (opens a new tab)");
  // The legend says what each line means and names the statuses it shows.
  const legend = box.querySelector(".pg-legend").textContent;
  for (const word of ["Solid arrow", "Dotted arrow", "apply", "Done", "Running", "Waiting", "Paused", "Failed", "Skipped", "Cancelled", "Resumed"]) {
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
  assert.ok(node("review").getAttribute("aria-label").includes(", Running, running test"));
  // So does focus on a link: a step's issue or pull request, or a part's pull request.
  const linkIn = (label) => box.querySelectorAll(".pg-nodes a").find((a) => a.getAttribute("aria-label").startsWith(label));
  for (const label of ["Issue #7: step design's issue", "PR #12: step ship's pull request", "Pull request #12: part 1's pull request"]) {
    linkIn(label).focus();
    G.show(box, G.fromTasks(moved), { label: "Plan 1", onActivate: (n) => activated.push(n.task) });
    assert.equal(document.activeElement, linkIn(label), `the focus stays on ${label}`);
  }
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
  const box = boxOf();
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
  assert.deepEqual(tabStops(box), ["a", "b", "c", "d", "e"], "one part: no header");
  const at = (id) => nodes.find((g) => g.getAttribute("data-step") === id);
  at("a").focus();
  // The arrow keys follow the arrows: right along one, left back, up and down in a stack.
  assert.equal(await press("ArrowRight"), "b");
  assert.equal(await press("ArrowDown"), "c");
  assert.equal(await press("ArrowDown"), "c", "nothing below the last in a stack");
  assert.equal(await press("ArrowUp"), "b");
  assert.equal(await press("ArrowRight"), "d");
  assert.equal(await press("ArrowLeft"), "b", "back along the arrow nearest its place in the stack");
  assert.equal(await press("End"), "e");
  assert.equal(await press("ArrowRight"), "e", "nothing after the last step");
  assert.equal(await press("Home"), "a");
  await press("Enter");
  assert.deepEqual(went, ["a"]);
  // + zooms in and 0 goes back to 100%; − never goes under it, so no text is under 12 px.
  const svgEl = box.querySelector(".pg-svg");
  const size = () => [svgEl.getAttribute("width"), svgEl.getAttribute("height")].map(Number);
  const [w, h] = size();
  assert.equal(w, 760, "at 100%, as wide as its view");
  assert.equal(svgEl.getAttribute("viewBox"), `0 0 ${w} ${h}`);
  await press("+");
  assert.deepEqual(size(), [950, Math.round(h * 1.25)]);
  assert.equal(box.querySelector(".pg-zoom-level").textContent, "125%");
  assert.equal(svgEl.getAttribute("viewBox"), `0 0 ${w} ${h}`, "zoomed, the drawing is the same, larger");
  await press("0");
  assert.deepEqual(size(), [w, h]);
  await press("-");
  assert.deepEqual(size(), [w, h], "never under 100%");
  const [zoomIn, zoomOut, reset] = box.querySelector(".pg-zoom").querySelectorAll("button");
  assert.equal(zoomOut.getAttribute("aria-disabled"), "true");
  await fire(zoomIn, "click");
  await fire(zoomIn, "click");
  assert.equal(size()[0], 1140);
  assert.equal(zoomOut.getAttribute("aria-disabled"), "false");
  await fire(zoomOut, "click");
  assert.equal(size()[0], 950);
  await fire(reset, "click");
  assert.deepEqual(size(), [w, h]);
  assert.equal(box.querySelector(".pg-zoom-level").textContent, "100%");

  // The plan check's problems are marked on their steps, in words on their cards and in
  // their accessible names.
  assert.equal(at("c").getAttribute("data-problem"), "error");
  assert.equal(at("e").getAttribute("data-problem"), "warning");
  assert.equal(at("a").getAttribute("data-problem"), null);
  assert.match(at("c").getAttribute("aria-label"), /, Error: line 3: no peer w, after a\. Go to its line$/);
  namedAsShown(box, "keys");
  const said = (id, role) => at(id).querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent).join(" ");
  assert.deepEqual([said("c", "error"), said("e", "warning")], ["Error: line 3: no peer w", "Warning: line 5: no reviewers"]);
  assert.ok(box.querySelector(".pg-legend").textContent.includes("A problem the plan check found"));

  // The table lists the same steps, in plan order, with what each does: what each depends on in
  // one column, and no Model column, as no step sets a model (#1539).
  const radios = box.querySelectorAll('[role="radio"]');
  assert.deepEqual(radios.map((r) => [r.textContent, r.getAttribute("aria-checked")]), [["Graph", "true"], ["Table", "false"]]);
  radios[0].focus();
  await fire(radios[0], "keydown", { key: "ArrowRight" });
  assert.equal(document.activeElement, radios[1]);
  assert.equal(radios[1].getAttribute("aria-checked"), "true");
  assert.ok(box.querySelector(".pg-canvas").hidden && !box.querySelector(".pg-table-box").hidden);
  const rows = box.querySelectorAll(".pg-table tbody tr");
  assert.deepEqual(rows.map((r) => r.children.map((c) => c.textContent).slice(0, 6)), [
    ["a", "Model step", "@w:app", "—", "—", "—"],
    ["b", "Model step", "@w:app", "a", "—", "—"],
    ["c", "Model step", "@w:app", "a", "—", "Error: line 3: no peer w"],
    ["d", "Approval", "@me", "b, c", "—", "—"],
    ["e", "Pull request step", "@w:app", "d", "—", "Warning: line 5: no reviewers"],
  ]);
  assert.deepEqual(box.querySelectorAll(".pg-table thead th").map((h) => h.textContent),
    ["Step", "Kind", "Runs on", "Depends on", "Checks", "Problems", "Links"]);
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
  const text = [
    "a @w:app model=gpt-5.1 verify=test one",
    "b after a @w:app apply=a two",
    "c after b approve @me three",
    "d after c pr @w:app Ship it",
    "e after d @w:app Clean up",
  ].join("\n");
  const box = boxOf(760);
  const graph = G.fromText(text);
  graph.nodes[0].issue = { number: 7, url: "https://github.com/o/r/issues/7" };
  graph.nodes[3].pull = { number: 9, url: "https://github.com/o/r/pull/9" };
  graph.nodes.forEach((n, i) => {
    n.status = ["done", "done", "running", "waiting", "waiting"][i];
  });
  const problems = [{ step: "b", error: true, message: "line 2: no peer w" }];
  G.show(box, graph, { label: "Plan", problems, marks: { a: "added", c: "changed" } });
  const texts = box.querySelectorAll(".pg-svg text");
  const classes = new Set(texts.flatMap((t) => (t.getAttribute("class") ?? "").split(" ")).filter(Boolean));
  for (const c of ["pg-name", "pg-mono", "pg-line", "pg-kind", "pg-status-line", "pg-mark", "pg-problem", "pg-part-name", "pg-part-line"]) {
    assert.ok(classes.has(c), `no ${c} label drawn`);
  }
  assert.deepEqual(box.querySelectorAll(".pg-link").map((a) => [a.textContent, a.getAttribute("href")]), [
    ["Pull request #9", "https://github.com/o/r/pull/9"],
    ["Issue #7", "https://github.com/o/r/issues/7"],
    ["PR #9", "https://github.com/o/r/pull/9"],
  ], "a part's pull request, and a step's issue and pull request, are links drawn");
  for (const t of texts) {
    const [value, sel] = strokeOf(t);
    assert.equal(value, "none", `"${t.textContent}" (${t.getAttribute("class") ?? t.parentNode.getAttribute("class")}) is outlined by ${sel}`);
  }
  // The boxes keep their outline.
  assert.notEqual(strokeOf(box.querySelector(".pg-box"))[0], "none");
  assert.notEqual(strokeOf(box.querySelector(".pg-part-box"))[0], "none");
  box.remove();
}

/// Plan 698's shape (as tests/plan_layout.test.cjs has it): 19 steps in three parts, each
/// ending in a pull request step.
const PLAN_698 = [
  "layout Lay out the plan view",
  "layout-check after layout apply=layout Check the layout",
  "layout-review after layout-check,layout Review the layout",
  "layout-fix after layout-review apply=layout Fix what the review found",
  "layout-docs after layout-fix Document the layout",
  "layout-signoff after layout-docs approve Sign off the layout",
  "layout-pr after layout-signoff pr Open the layout's pull request",
  "draw after layout-pr Draw the plan view",
  "draw-check after draw apply=draw Check the drawing",
  "draw-review after draw-check Review the drawing",
  "draw-fix after draw-review apply=draw Fix what the review found",
  "draw-signoff after draw-fix approve Sign off the drawing",
  "draw-pr after draw-signoff pr Open the drawing's pull request",
  "wire after draw-pr Wire the view into the page",
  "wire-docs after draw-pr Write the user guide",
  "wire-check after wire,wire-docs apply=wire Check the page",
  "wire-review after wire-check Review the page",
  "wire-signoff after wire-review approve Sign off the page",
  "wire-pr after wire-signoff pr Open the page's pull request",
];
const NAMES_698 = PLAN_698.map((line) => line.split(" ")[0]);

/// Plan 698's steps as GET /api/tasks gives them: step `i` is task 100 + i, with status
/// `statusOf(i)`, and what `more` has for it by its name.
function tasks698(statusOf, more = {}) {
  return PLAN_698.map((line, i) => {
    const [step, ...words] = line.split(" ");
    const t = { id: 100 + i, plan: 698, step, status: statusOf(i), target: "@w:app", after: [], provider: "copilot", started_ms: 1 };
    const title = [];
    for (let k = 0; k < words.length; k += 1) {
      if (words[k] === "after") {
        k += 1;
        t.after = words[k].split(",");
      } else if (words[k].startsWith("apply=")) t.shape = { apply: words[k].slice("apply=".length) };
      else if (words[k] === "approve") Object.assign(t, { approval: true, target: "@me" });
      else if (words[k] === "pr") t.pull_request = true;
      else title.push(words[k]);
    }
    return { ...t, prompt: title.join(" "), ...more[step] };
  });
}

async function wrapCases() {
  const box = boxOf(760);
  const opened = [];
  const running = tasks698((i) => (i < 2 ? "done" : i === 2 ? "running" : "waiting"));
  // Part 1 runs: its first two steps are done and its review is running.
  const laid = G.show(box, G.fromTasks(running), { label: "Plan 698", onActivate: (n) => opened.push(n.task), actionLabel: "Show its task" });
  assert.equal(laid.columns, 3, "three layers to a row at 760 px: part 1's seven wrap onto three rows");
  // Tab goes to part 1's header, then its steps in plan order across its wrapped rows, then
  // the headers of parts 2 and 3, folded while part 1 runs.
  assert.deepEqual(tabStops(box), ["part:layout-pr", ...NAMES_698.slice(0, 7), "part:draw-pr", "part:wire-pr"]);
  // Each header: its number and title (its pull request step's), its progress and its pull
  // request, and whether it is open.
  assert.deepEqual(["layout-pr", "draw-pr", "wire-pr"].map((k) => [toggleIn(box, k).getAttribute("aria-expanded"), toggleIn(box, k).getAttribute("aria-label")]), [
    ["true", "Part 1 of 3 · Open the layout's pull request, 2/7 done · 1 running, Pull request not open yet"],
    ["false", "Part 2 of 3 · Open the drawing's pull request, 0/6 done · after part 1, Pull request not open yet"],
    ["false", "Part 3 of 3 · Open the page's pull request, 0/6 done · after part 2, Pull request not open yet"],
  ]);
  assert.deepEqual(toggleIn(box, "layout-pr").querySelectorAll("text").map((t) => t.textContent),
    ["Part 1 of 3 · Open the layout's pull request", "2/7 done · 1 running", "Pull request not open yet"]);
  const expand = box.querySelector(".pg-tools").querySelectorAll("button").find((b) => b.textContent === "Expand all");
  assert.ok(!expand.hidden && expand.getAttribute("aria-disabled") === "false", "Expand all, while parts are folded");
  // Each card's accessible name says its status in words, as its card does.
  assert.equal(nodeIn(box, "layout-review").getAttribute("aria-label"),
    "layout-review, Review the layout, Model step · @w:app, Running, after layout-check, layout. Show its task");
  assert.match(nodeIn(box, "layout").getAttribute("aria-label"), /^layout, Lay out the plan view, Model step · @w:app, Done\. Show its task$/);
  assert.match(nodeIn(box, "layout-signoff").getAttribute("aria-label"), /^layout-signoff, Sign off the layout, Approval · @me, Waiting for layout-docs to finish, after layout-docs\. /);
  namedAsShown(box, "wrap");

  // The arrow keys follow the drawn arrows, onto the next row where they wrap.
  nodeIn(box, "layout-review").focus();
  assert.equal(await press("ArrowRight"), "layout-fix", "Right follows the arrow onto the next row");
  assert.equal(await press("ArrowLeft"), "layout-review", "Left goes back along it");
  assert.equal(await press("Home"), "layout");
  assert.equal(await press("ArrowRight"), "layout-check", "along the drawn arrow, not an implied one");
  assert.equal(await press("End"), "layout-pr");
  assert.equal(await press("ArrowRight"), "layout-pr", "part 2 is folded");
  // Enter, or a click, opens a step's task.
  nodeIn(box, "layout-review").focus();
  await press("Enter");
  await fire(nodeIn(box, "layout-fix").querySelector("text"), "click");
  assert.deepEqual(opened, [102, 103]);

  // Enter on a part's header folds the part, and its header keeps the focus; a click opens one.
  toggleIn(box, "layout-pr").focus();
  await press("Enter");
  assert.equal(document.activeElement, toggleIn(box, "layout-pr"));
  assert.equal(toggleIn(box, "layout-pr").getAttribute("aria-expanded"), "false");
  assert.equal(box.querySelectorAll(".pg-node").length, 0);
  await fire(toggleIn(box, "draw-pr"), "click");
  assert.equal(toggleIn(box, "draw-pr").getAttribute("aria-expanded"), "true");
  assert.deepEqual(box.querySelectorAll(".pg-node").map((g) => g.getAttribute("data-step")), NAMES_698.slice(7, 13));
  // Expand all opens every part: Tab goes through all 19 steps, and Right follows the arrow
  // into the next part.
  await fire(expand, "click");
  assert.equal(box.querySelectorAll(".pg-node").length, 19);
  assert.equal(expand.getAttribute("aria-disabled"), "true", "every part is open");
  assert.deepEqual(tabStops(box), [
    "part:layout-pr", ...NAMES_698.slice(0, 7), "part:draw-pr", ...NAMES_698.slice(7, 13), "part:wire-pr", ...NAMES_698.slice(13),
  ]);
  nodeIn(box, "layout-pr").focus();
  assert.equal(await press("ArrowRight"), "draw", "Right follows the arrow into the next part");
  assert.equal(await press("ArrowLeft"), "layout-pr");
  box.remove();

  // The plan moves on: part 1 done and its pull request merged, part 2 running with its pull
  // request open and its CI failing. The part with the focus in it stays open (focus never
  // moves by itself) until the focus leaves; then part 1 folds and part 2 opens.
  const moved = tasks698((i) => (i < 12 ? "done" : i === 12 ? "running" : "waiting"), {
    "layout-pr": { pull: { number: 41, url: "https://github.com/o/r/pull/41" }, card: { pull: { state: "merged", ci: "passing" } } },
    "draw-pr": { pull: { number: 42, url: "https://github.com/o/r/pull/42" }, card: { pull: { state: "open", ci: "failing" } } },
  });
  const again = boxOf(760);
  G.show(again, G.fromTasks(running), { label: "Plan 698" });
  nodeIn(again, "layout-pr").focus();
  G.show(again, G.fromTasks(moved), { label: "Plan 698" });
  assert.equal(document.activeElement, nodeIn(again, "layout-pr"), "the focus stays on its step");
  assert.equal(toggleIn(again, "layout-pr").getAttribute("aria-expanded"), "true", "and its part stays open");
  document.body.focus();
  G.show(again, G.fromTasks(moved), { label: "Plan 698" });
  assert.deepEqual(["layout-pr", "draw-pr", "wire-pr"].map((k) => toggleIn(again, k).getAttribute("aria-expanded")), ["false", "true", "false"]);
  assert.deepEqual(["layout-pr", "draw-pr"].map((k) => toggleIn(again, k).getAttribute("aria-label")), [
    "Part 1 of 3 · Open the layout's pull request, 7/7 done, Pull request #41 · merged",
    "Part 2 of 3 · Open the drawing's pull request, 5/6 done · 1 running · after part 1, Pull request #42 · open, CI failing",
  ]);
  // A part's pull request is a link of its own, saying how it stands.
  assert.deepEqual(again.querySelectorAll(".pg-part .pg-link").map((a) => [a.getAttribute("href"), a.textContent, a.getAttribute("aria-label")]), [
    ["https://github.com/o/r/pull/41", "Pull request #41 · merged", "Pull request #41 · merged: part 1's pull request (opens a new tab)"],
    ["https://github.com/o/r/pull/42", "Pull request #42 · open, CI failing", "Pull request #42 · open, CI failing: part 2's pull request (opens a new tab)"],
  ]);
  namedAsShown(again, "the plan moved on");
  again.remove();
}

async function impliedCases() {
  // Plan 668's shape: seven steps that each list every earlier step, then a pull request step
  // after the last.
  const names = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];
  const text = [
    ...names.map((s, i) => `${s}${i ? ` after ${names.slice(0, i).join(",")}` : ""} @w:app Step ${i + 1}`),
    "ship after s7 pr @w:app Open the pull request",
  ].join("\n");
  const graph = G.fromText(text);
  assert.equal(graph.edges.length, 22, "22 after links");
  const box = boxOf(1440);
  G.show(box, graph, { label: "Plan 668" });
  assert.equal(box.querySelectorAll(".pg-part-toggle").length, 0, "one part: no header");
  const pairs = (list) => list.map((p) => `${p.getAttribute("data-from")}->${p.getAttribute("data-to")}`);
  // 7 arrows, each dotted (each step only runs after the other); 15 implied ones hidden.
  const drawn = box.querySelectorAll(".pg-edges .pg-edge");
  assert.deepEqual(pairs(drawn), ["s1->s2", "s2->s3", "s3->s4", "s4->s5", "s5->s6", "s6->s7", "s7->ship"]);
  assert.ok(drawn.every((p) => p.getAttribute("class") === "pg-edge pg-edge-after"));
  const implied = () => box.querySelectorAll(".pg-implied-edges .pg-edge");
  assert.equal(implied().length, 15);
  assert.ok(implied().every((p) => /^M[\d.]+ [\d.]+( L[\d.]+ [\d.]+)+$/.test(p.getAttribute("d"))), "each routed, to show");
  const shown = () => pairs(implied().filter((p) => p.getAttribute("data-shown") === "true"));
  const listed = () => {
    const list = box.querySelector(".pg-implied-list");
    return list.hidden ? [] : list.querySelectorAll("li").map((li) => li.textContent);
  };
  const lit = () => Object.fromEntries(box.querySelectorAll(".pg-node").map((g) => [g.getAttribute("data-step"), g.getAttribute("data-lit")]));
  const svgEl = box.querySelector(".pg-svg");
  assert.ok(!box.querySelector(".pg-deps").hidden);
  assert.equal(box.querySelector(".pg-implied-count").textContent, "15 implied arrows hidden");
  assert.deepEqual([shown(), listed(), svgEl.getAttribute("data-tracing")], [[], [], null]);
  // Hovering s4 shows its implied arrows and lists them, and lights up the steps it waits for
  // and those that wait for it, with its own arrows, dimming the rest.
  await fire(nodeIn(box, "s4"), "pointerenter");
  assert.deepEqual(shown(), ["s1->s4", "s2->s4", "s4->s6", "s4->s7"]);
  assert.deepEqual(listed(), [
    "s4 runs after s1: implied by s1 → s2 → s3 → s4",
    "s4 runs after s2: implied by s2 → s3 → s4",
    "s6 runs after s4: implied by s4 → s5 → s6",
    "s7 runs after s4: implied by s4 → s5 → s6 → s7",
  ]);
  assert.equal(svgEl.getAttribute("data-tracing"), "true");
  assert.deepEqual(lit(), { s1: "near", s2: "near", s3: "near", s4: "self", s5: "near", s6: "near", s7: "near", ship: null });
  assert.deepEqual(pairs(drawn.filter((p) => p.getAttribute("data-lit"))), ["s3->s4", "s4->s5"]);
  await fire(nodeIn(box, "s4"), "pointerleave");
  assert.deepEqual([shown(), listed(), svgEl.getAttribute("data-tracing")], [[], [], null]);
  // Focusing a step does the same, until it loses the focus.
  await fire(nodeIn(box, "s2"), "focus");
  assert.deepEqual(shown(), ["s2->s4", "s2->s5", "s2->s6", "s2->s7"]);
  await fire(nodeIn(box, "s2"), "blur");
  assert.deepEqual(shown(), []);
  // Show every dependency shows and lists all 15, and hides them again.
  const every = box.querySelector(".pg-deps").querySelector("button");
  assert.deepEqual([every.textContent, every.getAttribute("aria-pressed")], ["Show every dependency", "false"]);
  await fire(every, "click");
  assert.equal(every.getAttribute("aria-pressed"), "true");
  assert.deepEqual([shown().length, listed().length], [15, 15]);
  assert.equal(box.querySelector(".pg-implied-count").textContent, "15 implied arrows shown, dashed");
  await fire(every, "click");
  assert.deepEqual([shown(), listed(), every.getAttribute("aria-pressed")], [[], [], "false"]);
  assert.ok(box.querySelector(".pg-legend").textContent.includes("Dashed arrow: an implied dependency"));
  box.remove();
}

function wholeCases() {
  const name = "implement-the-plan-view-layout-with-parts-and-wrapped-rows";
  const who = "@worker-with-a-long-name:folder-with-a-very-long-name";
  const graph = G.fromSteps([
    { id: "start", kind: "model", target: "@w:app", status: "done" },
    { id: name, kind: "squad", target: who, status: "running", after: ["start"] },
    { id: "ship", kind: "pr", target: who, status: "waiting", after: [name] },
  ]);
  const box = boxOf();
  for (const width of [150, 320, 760, 1440]) {
    const at = `${width} px`;
    box.clientWidth = width;
    const laid = G.show(box, graph, { label: "Long names" });
    assert.equal(laid.scale, 1, `${at}: at 100%`);
    assert.equal(Number(box.querySelector(".pg-svg").getAttribute("width")), Math.max(width, 2 * L.SIZE.pad + L.SIZE.minW),
      `${at}: never narrower than a card, so a narrow view scrolls sideways`);
    const cards = box.querySelectorAll(".pg-node");
    assert.equal(cards.length, 3);
    for (const g of cards) {
      const id = g.getAttribute("data-step");
      const node = graph.nodes.find((n) => n.id === id);
      const [w, h] = ["width", "height"].map((k) => Number(g.querySelector(".pg-box").getAttribute(k)));
      // No text under 12 px, none past its card's edges, none cut short.
      for (const t of g.querySelectorAll("text")) {
        const font = {
          size: Number(t.getAttribute("font-size")),
          weight: Number(t.getAttribute("font-weight")),
          mono: t.getAttribute("class").split(" ").includes("pg-mono"),
        };
        const [x, y] = [Number(t.getAttribute("x")), Number(t.getAttribute("y"))];
        const said = `${at}: ${id}'s "${t.textContent}"`;
        assert.ok(font.size >= 12, `${said} is ${font.size} px`);
        assert.ok(x >= 16 && x + G.measure(t.textContent, font) <= w - 12, `${said} runs past its card's edge`);
        assert.ok(y - font.size >= 0 && y + font.size / 4 <= h, `${said} is cut at its card's top or bottom`);
        assert.ok(!t.textContent.includes("…"), `${said} is cut short`);
      }
      const role = (r) => g.querySelectorAll(`text[data-role="${r}"]`).map((t) => t.textContent);
      // Its name and its kind and who runs it, whole, on as many lines as they need.
      assert.equal(role("name").join(""), id, `${at}: ${id}'s name`);
      if (id === name) assert.ok(role("name").length > 1, `${at}: the long name wraps`);
      const kind = `${G.KINDS[node.kind]} · ${node.target}`;
      assert.equal(role("kind").join("").replace(/\s+/g, ""), kind.replace(/\s+/g, ""), `${at}: ${id}'s kind and who runs it`);
      if (node.target === who) assert.ok(role("kind").length > 1, `${at}: ${id}'s kind and who runs it wrap`);
      // Its status in words, beside its icon.
      assert.deepEqual(role("status"), [G.STATUSES[node.status]]);
      assert.equal(g.querySelector(".pg-icon").getAttribute("data-status"), node.status);
    }
  }
  box.remove();
}

/// The time the cases of a running plan's cards are drawn as of (show's `now`), and the time
/// `minutes` before it.
const NOW = Date.UTC(2026, 11, 8, 10, 0, 0);
const ago = (minutes) => NOW - minutes * 60_000;

/// `tasks` (a running plan's steps, as GET /api/tasks gives them) drawn as of `now` in a new
/// box `width` px wide, every part open: the box, its layout, a step's card, what a card says
/// in a role (its lines joined), and the links drawn on a card.
function liveBox(tasks, { width = 1440, now = NOW } = {}) {
  const box = boxOf(width);
  const graph = G.fromTasks(tasks);
  const opts = { label: `Plan ${tasks[0].plan}`, now, onActivate: () => {}, actionLabel: "Show its task" };
  G.show(box, graph, opts);
  const expand = box.querySelector(".pg-tools").querySelectorAll("button").find((b) => b.textContent === "Expand all");
  if (!expand.hidden) fire(expand, "click");
  const laid = G.show(box, graph, opts);
  const card = (id) => nodeIn(box, id);
  return {
    box,
    laid,
    card,
    said: (id, role) => card(id).querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent).join(" "),
    links: (id) => box.querySelectorAll(".pg-nodes a").filter((a) => a.getAttribute("transform") === card(id).getAttribute("transform")),
  };
}

/// Every card of `laid` drawn in `box` holds what it says (`at` names the case): each of its
/// lines drawn, none under 12 px, none past its card's edges or cut at its top or bottom, and
/// none cut short but the last line of what it does, which takes two lines at most; and the
/// card is as tall as its lines.
function fits(box, laid, at) {
  for (const c of laid.cards) {
    const g = nodeIn(box, c.id);
    const [w, h] = ["width", "height"].map((k) => Number(g.querySelector(".pg-box").getAttribute(k)));
    const links = box.querySelectorAll(".pg-nodes a").filter((a) => a.getAttribute("transform") === g.getAttribute("transform"));
    const texts = [...g.querySelectorAll("text"), ...links.flatMap((a) => a.querySelectorAll("text"))];
    assert.equal(texts.length, c.lines.length, `${at}: step ${c.id} draws each of its lines`);
    const titles = texts.filter((t) => t.getAttribute("data-role") === "title");
    assert.ok(titles.length <= 2, `${at}: step ${c.id} says what it does on two lines at most`);
    for (const t of texts) {
      const font = {
        size: Number(t.getAttribute("font-size")),
        weight: Number(t.getAttribute("font-weight")),
        mono: t.getAttribute("class").split(" ").includes("pg-mono"),
      };
      const [x, y] = [Number(t.getAttribute("x")), Number(t.getAttribute("y"))];
      const said = `${at}: step ${c.id}'s "${t.textContent}"`;
      assert.ok(font.size >= 12, `${said} is ${font.size} px`);
      assert.ok(x >= 16 && x + G.measure(t.textContent, font) <= w - 12, `${said} runs past its card's edge`);
      assert.ok(y - font.size >= 0 && y + font.size / 4 <= h, `${said} is cut at its card's top or bottom`);
      assert.ok(!t.textContent.includes("…") || t === titles.at(-1), `${said} is cut short`);
    }
    const last = c.lines.at(-1);
    assert.equal(h, last.top + last.lineHeight + L.SIZE.cardY, `${at}: step ${c.id} is as tall as its lines`);
  }
}

function statusCases() {
  const tasks = [
    task(41, "design", "done", {
      prompt: "Write the design.", finished_ms: ago(40),
      card: { kind: "model", who: "@w1:app", peer: "w1", started_ms: ago(40) - 245_000, attempt: 1, attempts: 1 },
    }),
    task(42, "impl", "running", {
      after: ["design"], target: "w2", prompt: "Build the parser. Then wire it in.",
      progress: { phase: "running", text: "editing src/parser.rs", attempt: 2, attempts: 3 },
      card: { kind: "model", who: "@w2:app", peer: "w2", started_ms: ago(14) - 20_000, attempt: 1, attempts: 3 },
    }),
    task(43, "lint", "failed", {
      after: ["design"], squad: "qa", target: "qa1", finished_ms: ago(2),
      output: "I changed it.\n\nAttempt 2 of 2, after these checks failed: lint",
      card: {
        kind: "squad", who: "#qa:app", peer: "qa1", started_ms: ago(20), attempt: 2, attempts: 2, failure: "check lint failed",
        checks: [{ name: "test", passed: true, millis: 3000 }, { name: "lint", passed: false, millis: 500 }],
      },
    }),
    task(44, "ok", "done", {
      after: ["design"], approval: true, target: "carol", finished_ms: ago(1),
      card: { kind: "approval", who: "@carol", peer: "carol", started_ms: ago(6), waits: [{ kind: "approval", since_ms: ago(6), until_ms: ago(1) }] },
    }),
    // Kept from before its card was: why it failed is the first line of its error.
    task(45, "old", "failed", { after: ["design"], output: "\n  the peer w3 stopped  \nThe model had changed two files." }),
    task(46, "fresh", "running", {
      after: ["design"], target: "w1", progress: { phase: "running", text: "the model is working" },
      card: { kind: "model", who: "@w1:app", peer: "w1", started_ms: NOW - 20_000 },
    }),
  ];
  const { box, laid, card, said } = liveBox(tasks);
  // Beside its status's icon: where each runs, its attempt and for how long; where each ran
  // (a sign-off, who approved it) and how long it took; why each failed.
  assert.deepEqual(Object.fromEntries(tasks.map((t) => [t.step, said(t.step, "status")])), {
    design: "Done on w1 in 4 min 5 s",
    impl: "Running on w2 for 14 min · attempt 2 of 3",
    lint: "Failed: check lint failed",
    ok: "Done by carol in 5 min",
    old: "Failed: the peer w3 stopped",
    fresh: "Running on w1 for less than a minute",
  });
  for (const t of tasks) assert.equal(card(t.step).querySelector(".pg-icon").getAttribute("data-status"), t.status);
  // What a running step is doing now, under its status's words; a step that ended does nothing.
  assert.deepEqual(["impl", "fresh", "design", "lint"].map((id) => said(id, "now")), ["editing src/parser.rs", "the model is working", "", ""]);
  const [words, now] = ["status", "now"].map((role) => card("impl").querySelector(`text[data-role="${role}"]`));
  assert.equal(now.getAttribute("x"), words.getAttribute("x"), "it starts where the status's words do");
  // The failed step's checks, how each ended.
  assert.equal(said("lint", "checks"), "Checks: test passed (3.0 s), lint failed (0.5 s)");
  // The same in each card's accessible name, as its card says it.
  assert.equal(card("impl").getAttribute("aria-label"),
    "impl, Build the parser, Model step · w2, Running on w2 for 14 min · attempt 2 of 3, editing src/parser.rs, after design. Show its task");
  assert.equal(card("design").getAttribute("aria-label"), "design, Write the design, Model step · @bob:app, Done on w1 in 4 min 5 s. Show its task");
  assert.equal(card("lint").getAttribute("aria-label"),
    "lint, do lint, Squad step · #qa (qa1), Failed: check lint failed, Checks: test passed (3.0 s), lint failed (0.5 s), after design. Show its task");
  namedAsShown(box, "status");
  fits(box, laid, "status");
  // Drawn again later, how long each has run keeps up; how long one took stays.
  G.show(box, G.fromTasks(tasks), { label: "Plan 1", now: NOW + 6 * 60_000, onActivate: () => {}, actionLabel: "Show its task" });
  assert.deepEqual(["impl", "fresh", "design"].map((id) => said(id, "status")), [
    "Running on w2 for 20 min · attempt 2 of 3", "Running on w1 for 6 min", "Done on w1 in 4 min 5 s",
  ]);
  box.remove();
}

/// Issue #2884: a check a step's worker signed as not affected by its change, unrun, shows on
/// its card as "clippy: not affected (Markdown only)", on a line of its own in its own style,
/// never among the checks that passed or failed; a forced check, one force= adds that verify=
/// doesn't list too, shows as passed or failed like any other.
function unaffectedCases() {
  const md = "Markdown only";
  const tasks = [
    task(51, "docs", "done", {
      shape: { checks: ["clippy", "changed"] }, finished_ms: ago(1),
      card: {
        kind: "model", who: "@w1:app", peer: "w1", started_ms: ago(2),
        not_affected: [{ name: "clippy", why: md }, { name: "changed", why: md }],
      },
    }),
    task(52, "forced", "done", {
      shape: { checks: ["changed", "clippy"] }, finished_ms: ago(1),
      card: {
        kind: "model", who: "@w1:app", peer: "w1", started_ms: ago(6),
        checks: [{ name: "clippy", passed: true, millis: 4000 }],
        not_affected: [{ name: "changed", why: md }],
      },
    }),
    task(53, "rust", "failed", {
      shape: { checks: ["fmt", "clippy"] }, finished_ms: ago(1),
      card: {
        kind: "model", who: "@w1:app", peer: "w1", started_ms: ago(6), failure: "check clippy failed",
        checks: [{ name: "fmt", passed: true, millis: 1000, toolchain: { rustc: "1.100.1" } },
          { name: "clippy", passed: false, millis: 5000, toolchain: { rustc: "1.100.1", clippy: "0.1.100" } }],
        left_to_ci: ["test"],
      },
    }),
    task(54, "ship", "done", {
      pull_request: true, finished_ms: ago(1),
      card: {
        kind: "pr", who: "@w1:app", peer: "w1", started_ms: ago(35),
        checks: [{ name: "changed", passed: false, timed_out_to_ci: true, millis: 1800000 },
          { name: "claims", passed: false, timed_out_to_ci: true, millis: 1800000, toolchain: { rustc: "1.100.1" } }],
        left_to_ci: ["claims"],
      },
    }),
  ];
  const { box, laid, card, said } = liveBox(tasks);
  assert.deepEqual(tasks.map((t) => [said(t.step, "checks"), said(t.step, "unaffected")]), [
    // None ran: the checks it asked for aren't listed as if still to run.
    ["", "clippy: not affected (Markdown only), changed: not affected (Markdown only)"],
    ["Checks: clippy passed (4.0 s)", "changed: not affected (Markdown only)"],
    ["Checks: fmt passed (1.0 s) · rustc 1.100.1, clippy failed (5.0 s) · rustc 1.100.1, clippy 0.1.100, test left to CI", ""],
    ["Checks: changed timed out on this worker; CI decides (30 min), claims timed out on this worker; CI decides (30 min) · rustc 1.100.1", ""],
  ]);
  const line = card("forced").querySelector('text[data-role="unaffected"]');
  assert.equal(line.getAttribute("class"), "pg-line pg-unaffected");
  assert.equal(card("forced").querySelector('text[data-role="checks"]').getAttribute("class"), "pg-line pg-checks");
  // Its accessible name says the same.
  assert.equal(card("docs").getAttribute("aria-label"),
    "docs, do docs, Model step · @bob:app, Done on w1 in 1 min, clippy: not affected (Markdown only), changed: not affected (Markdown only). Show its task");
  assert.ok(card("forced").getAttribute("aria-label")
    .includes("Checks: clippy passed (4.0 s), changed: not affected (Markdown only)"), card("forced").getAttribute("aria-label"));
  namedAsShown(box, "unaffected");
  fits(box, laid, "unaffected");
  box.remove();
  // A plan's text lists the checks force= adds beside verify='s, each once.
  const graph = G.fromText("docs @w1:app verify=fmt,clippy force=clippy,changed Write the docs");
  assert.deepEqual(plain(graph.nodes[0].checks), ["fmt", "clippy", "changed"]);
  // The CSS sets it apart from the checks that passed or failed.
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8");
  assert.match(css, /\.pg-svg \.pg-unaffected \{ font-style: italic; \}/);
}

/// Issue #3833: while a pull request that opened with a check left to CI waits, its card on the
/// graph warns of it, and so does its accessible name; one that opened with none has no such
/// line, and once the step ends its checks say it instead, once.
function openingCases() {
  const warning = "`changed` timed out on this worker; CI decides.";
  const waiting = (more) => ({
    pull_request: true, pull: { number: 7, url: "https://github.com/o/r/pull/7" },
    card: { kind: "pr", who: "@w1:app", peer: "w1", started_ms: ago(35) },
    progress: { phase: "pull_request", waiting: "github", text: "waiting for CI", ...more },
  });
  const { box, laid, card, said } = liveBox([
    task(61, "left", "running", { note: warning, ...waiting({ opening_warning: warning }) }),
    task(62, "clean", "running", waiting()),
    task(63, "merged", "done", {
      ...waiting(), progress: null, note: warning, finished_ms: ago(1),
      card: {
        kind: "pr", who: "@w1:app", peer: "w1", started_ms: ago(35),
        checks: [{ name: "changed", passed: false, timed_out_to_ci: true, millis: 1800000 }],
      },
    }),
  ]);
  assert.deepEqual(["left", "clean", "merged"].map((id) => said(id, "warning")), [`Warning: ${warning}`, "", ""]);
  assert.ok(card("left").getAttribute("aria-label").includes("Warning: `changed` timed out on this worker; CI decides"),
    card("left").getAttribute("aria-label"));
  assert.equal(said("merged", "checks"), "Checks: changed timed out on this worker; CI decides (30 min)");
  namedAsShown(box, "opening");
  fits(box, laid, "opening");
  box.remove();
}

function waitsCases() {
  // The plan's wait: lines hold each step that hasn't started: the issues it waits for, and
  // whether each is open, and the plans; one that waits for you says so.
  const waits = [
    { wait: "#1393", state: "waiting", text: "Waiting for #1393 (Plan view) to merge", open: true, by: { plan: 701, title: "Plan view", steps: 3, done: 1, failed: 0 } },
    { wait: "acme/app#12", state: "waiting", text: "Waiting for acme/app#12" },
    { wait: "plan 698", state: "waiting", text: "Waiting for plan 698 (Layout) to finish and merge its pull requests" },
    { wait: "#1402", state: "blocked", text: "Waiting for you: #1402 (Old idea) was closed as not planned", open: false },
    { wait: "#1400", state: "met", text: "#1400 is done", open: false },
    { wait: "#1401", state: "dropped", text: "Started without waiting for #1401" },
  ];
  const held = (planRun) => [
    task(51, "build", "waiting", { plan: 7, plan_run: planRun }),
    task(52, "check", "waiting", { plan: 7, after: ["build"], plan_run: planRun }),
  ];
  let page = liveBox(held({ started_ms: ago(30), waits }));
  const holding = "Waiting for #1393 (open), acme/app#12 and plan 698; Waiting for you: #1402 (Old idea) was closed as not planned";
  assert.deepEqual([page.said("build", "status"), page.said("check", "status")], [holding, holding]);
  assert.ok(page.card("check").getAttribute("aria-label").includes(`, ${holding}, after build. `));
  fits(page.box, page.laid, "the plan's waits");
  page.box.remove();
  // Once they are met, a step waits for the steps before it that haven't ended.
  page = liveBox(held({ started_ms: ago(30), waits: waits.map((w) => ({ ...w, state: "met" })) }));
  assert.deepEqual([page.said("build", "status"), page.said("check", "status")], ["Waiting", "Waiting for build to finish"]);
  page.box.remove();
  // Its owner paused the plan.
  page = liveBox([task(53, "later", "waiting", { plan: 8, paused: { plan: { by: "alice", at_ms: ago(9) } } })]);
  assert.equal(page.said("later", "status"), "Paused: alice paused the plan");
  page.box.remove();

  // Each step under way that only waits says what for, and since how long where known.
  const pull = (n) => ({ number: n, url: `https://github.com/o/r/pull/${n}` });
  const pr = (id, step, more) => task(id, step, "running", { pull_request: true, target: "w", pull: pull(id), ...more });
  const tasks = [
    task(61, "design", "done"),
    task(62, "impl", "running", { after: ["design"], progress: { phase: "running", text: "editing src/lib.rs" } }),
    task(63, "docs", "waiting", { after: ["design"] }),
    task(64, "review", "waiting", { after: ["impl", "docs", "design"] }),
    task(65, "queued", "running", {
      after: ["design"], target: "w1", progress: { phase: "queued", text: "waiting for a free slot (1 task ahead)" },
      card: { kind: "model", peer: "w1", started_ms: ago(3), waits: [{ kind: "slot", since_ms: ago(3) }] },
    }),
    pr(66, "ci", {
      progress: { phase: "pull_request", waiting: "github", ci: "pending", text: "waiting for CI on #66" },
      card: { kind: "pr", peer: "w", started_ms: ago(40), waits: [{ kind: "ci", since_ms: ago(7) }], pull: { state: "open", ci: "pending" } },
    }),
    pr(67, "person", {
      progress: { phase: "pull_request", waiting: "person", text: "a check failed that a person must fix" },
      card: {
        kind: "pr", peer: "w", started_ms: ago(40),
        waits: [{ kind: "ci", since_ms: ago(40), until_ms: ago(25) }, { kind: "person", since_ms: ago(25) }], pull: { state: "open", ci: "failing" },
      },
    }),
    pr(68, "merge", {
      progress: { phase: "pull_request", waiting: "merge", text: "ready to merge" },
      card: { kind: "pr", peer: "w", started_ms: ago(40), waits: [{ kind: "merge", since_ms: ago(1) }], pull: { state: "open", ci: "passing" } },
    }),
    pr(76, "held-merge", {
      paused: { merge: { by: "you", at_ms: ago(1) } },
      progress: { phase: "pull_request", waiting: "merge", text: "ready to merge" },
    }),
    task(69, "carol", "waiting", {
      after: ["design"], approval: true, target: "carol", approval_wait: { kind: "answer", owner: false },
      card: { kind: "approval", who: "@carol", peer: "carol", started_ms: ago(65), waits: [{ kind: "approval", since_ms: ago(65) }] },
    }),
    task(70, "mine", "waiting", {
      after: ["design"], approval: true, target: "me", approval_wait: { kind: "answer", owner: true },
      card: { kind: "approval", who: "@me", peer: "me", started_ms: ago(2), waits: [{ kind: "approval", since_ms: ago(2) }] },
    }),
    task(71, "redo", "waiting", {
      after: ["design"], approval: true, target: "carol",
      approval_wait: { kind: "redo", text: "asks carol again once impl is redone (round 1 of 2)" },
    }),
    task(72, "held", "waiting", { after: ["design"], paused: { step: { by: "alice", at_ms: ago(9) } } }),
    // From agents that kept no card yet: what its progress says it waits for.
    task(73, "github", "running", {
      after: ["design"], waiting_since_ms: ago(4), progress: { phase: "pull_request", waiting: "github", text: "waiting for a review" },
    }),
    task(74, "slot", "running", { after: ["design"], target: "w4", waiting_since_ms: ago(2), progress: { phase: "queued", text: "waiting for a free slot" } }),
    task(75, "checks", "running", { after: ["design"], progress: { phase: "pull_request", waiting: "github", ci: "pending", text: "waiting for CI" } }),
    // Its peer's machine holds it, not its slots (#4247).
    ...[
      [77, "memory", "waiting for memory: 4.7 GiB available, the floor is 6.4 GiB (next in line)"],
      [78, "budget", "waiting for a free slot on this machine: 5 of 5 in use (1 task ahead)"],
    ].map(([id, step, text]) => task(id, step, "running", {
      after: ["design"], target: "w1", progress: { phase: "queued", text },
      card: { kind: "model", peer: "w1", started_ms: ago(3), waits: [{ kind: "slot", since_ms: ago(3) }] },
    })),
  ];
  page = liveBox(tasks);
  const waiting = tasks.filter((t) => !["design", "impl"].includes(t.step));
  assert.deepEqual(Object.fromEntries(waiting.map((t) => [t.step, page.said(t.step, "status")])), {
    docs: "Waiting",
    review: "Waiting for impl and docs to finish",
    queued: "Waiting for a free slot on w1 for 3 min",
    ci: "Waiting for CI for 7 min",
    person: "Needs you · waiting for a person for 25 min",
    merge: "Waiting to merge for 1 min",
    "held-merge": "Needs you · merge held by you for 1 min: the boss merges it once the hold is released and CI is green",
    carol: "Waiting for carol's approval for 1 h 5 min",
    mine: "Needs you · waiting for your approval for 2 min",
    redo: "Waiting: it asks carol again once impl is redone (round 1 of 2)",
    held: "Paused: alice paused it",
    github: "Waiting on GitHub for 4 min",
    slot: "Waiting for a free slot on w4 for 2 min",
    checks: "Waiting for CI",
    memory: "Waiting for memory for 3 min",
    budget: "Waiting: machine at 5 of 5 for 3 min",
  });
  // Each in its status: one that waits for its owner, or for its held merge's release, needs
  // them, and a paused one is paused.
  const statusOf = { person: "needs_you", mine: "needs_you", "held-merge": "needs_you", held: "paused" };
  for (const t of waiting) {
    const status = statusOf[t.step] ?? "waiting";
    assert.equal(page.card(t.step).getAttribute("data-status"), status, `${t.step} is ${status}`);
    assert.equal(page.card(t.step).querySelector(".pg-icon").getAttribute("data-status"), status, `${t.step} has the ${status} icon`);
  }
  // With what its peer says, under it, and in its accessible name.
  assert.equal(page.said("ci", "now"), "waiting for CI on #66");
  assert.ok(page.card("ci").getAttribute("aria-label").includes(", Waiting for CI for 7 min, waiting for CI on #66, "));
  assert.ok(page.card("carol").getAttribute("aria-label").startsWith("carol, do carol, Approval · carol, Waiting for carol's approval for 1 h 5 min, "));
  namedAsShown(page.box, "waits");
  fits(page.box, page.laid, "waits");
  page.box.remove();
}

function pullsCases() {
  const pull = (n) => ({ number: n, url: `https://github.com/o/r/pull/${n}` });
  const pr = (id, step, status, more) => task(id, step, status, { pull_request: true, target: "w", ...more });
  const tasks = [
    pr(91, "unopened", "waiting", { card: { kind: "pr", pull: { state: "not_open" } } }),
    pr(92, "opening", "running", {
      progress: { phase: "pull_request", text: "opening the pull request" },
      card: { kind: "pr", peer: "w", started_ms: ago(1), pull: { state: "not_open" } },
    }),
    pr(93, "passing", "running", {
      pull: pull(41), progress: { phase: "pull_request", waiting: "merge", text: "ready to merge" },
      card: { kind: "pr", peer: "w", started_ms: ago(30), pull: { state: "open", ci: "passing" } },
    }),
    pr(94, "failing", "running", {
      pull: pull(42), progress: { phase: "pull_request", waiting: "person", text: "a check failed" },
      card: { kind: "pr", peer: "w", started_ms: ago(30), pull: { state: "open", ci: "failing" } },
    }),
    pr(95, "pending", "running", {
      pull: pull(45), progress: { phase: "pull_request", waiting: "github", ci: "pending", text: "waiting for CI" },
      card: { kind: "pr", peer: "w", started_ms: ago(30), pull: { state: "open", ci: "pending" } },
    }),
    pr(96, "merged", "done", {
      pull: pull(43), finished_ms: ago(5), card: { kind: "pr", peer: "w", started_ms: ago(65), pull: { state: "merged", ci: "passing" } },
    }),
    pr(97, "closed", "failed", {
      pull: pull(44), finished_ms: ago(5),
      card: { kind: "pr", peer: "w", started_ms: ago(65), pull: { state: "closed", ci: "passing" }, failure: "pull request #44 closed without being merged" },
    }),
    pr(98, "none", "failed", { card: { kind: "pr", pull: { state: "not_open" }, failure: "the peer w stopped" } }),
  ];
  const { box, laid, card, said, links } = liveBox(tasks);
  // Not open yet (or none opened, by a step that ended) in words; once open, its link says how
  // CI stands on it, or that it merged or closed without merging.
  const pulls = Object.fromEntries(tasks.map((t) => [t.step, said(t.step, "pull-state") || links(t.step).map((a) => a.textContent).join(" | ")]));
  assert.deepEqual(pulls, {
    unopened: "Pull request not open yet",
    opening: "Pull request not open yet",
    passing: "PR #41 · open, CI passing",
    failing: "PR #42 · open, CI failing",
    pending: "PR #45 · open, CI running",
    merged: "PR #43 · merged",
    closed: "PR #44 · closed without merging",
    none: "No pull request opened",
  });
  assert.deepEqual(links("passing").map((a) => [a.getAttribute("href"), a.getAttribute("target"), a.getAttribute("aria-label")]), [
    ["https://github.com/o/r/pull/41", "_blank", "PR #41 · open, CI passing: step passing's pull request (opens a new tab)"],
  ]);
  assert.deepEqual([said("merged", "status"), said("closed", "status")], ["Done on w in 1 h", "Failed: pull request #44 closed without being merged"]);
  // The same in each card's accessible name, and in its part's header.
  const named = (id) => card(id).getAttribute("aria-label");
  assert.ok(named("unopened").includes(", Pull request not open yet. "), named("unopened"));
  assert.ok(named("failing").includes(", pull request #42, open, CI failing. "), named("failing"));
  assert.ok(named("merged").includes(", pull request #43, merged. "), named("merged"));
  assert.ok(named("none").includes(", No pull request opened. "), named("none"));
  assert.equal(toggleIn(box, "failing").getAttribute("aria-label"), "Part 4 of 8 · do failing, 0/1 done, Pull request #42 · open, CI failing");
  namedAsShown(box, "pulls");
  fits(box, laid, "pulls");
  box.remove();
}

/// Issue #2468: plan 1973 resumes plan 1824, reusing its pull request step ship-mcp, whose pull
/// request #2401 merged there. Its task is as the boss serializes a reused step (see
/// ui::plan_view's a_reused_pull_request_steps_task_links_the_pull_request_it_merged): done,
/// with that pull request and its card saying it merged. Its card and its part's header link to
/// it; neither says it isn't open. A reused step whose record kept no pull request (one saved
/// before) links nowhere, and says how it ended instead.
function resumedCases() {
  const url = "https://github.com/mcbelton/proofkin/pull/2401";
  const resumed = (kept) => [
    task(1974, "mcp", "done", { plan: 1973, resumes: "20261213-015719-586ec", target: "w", card: { kind: "model", peer: "w" } }),
    task(1975, "ship-mcp", "done", {
      plan: 1973, after: ["mcp"], target: "w", pull_request: true, resumes: "20261213-015719-586ec",
      ...(kept ? { pull: { number: 2401, url } } : {}),
      card: { kind: "pr", peer: "w", pull: { state: "merged" } },
    }),
    task(1976, "docs", "running", { plan: 1973, after: ["ship-mcp"], target: "w", progress: { phase: "running", text: "writing" } }),
    task(1977, "ship-docs", "waiting", { plan: 1973, after: ["docs"], target: "w", pull_request: true, card: { kind: "pr", pull: { state: "not_open" } } }),
  ];
  const texts = (box) => box.querySelectorAll("text").map((t) => t.textContent);

  const kept = liveBox(resumed(true));
  assert.deepEqual(kept.links("ship-mcp").map((a) => [a.getAttribute("href"), a.textContent]), [[url, "PR #2401 · merged"]]);
  assert.equal(kept.said("ship-mcp", "pull-state"), "");
  const header = kept.box.querySelectorAll(".pg-part .pg-link")
    .filter((a) => a.getAttribute("aria-label").endsWith("part 1's pull request (opens a new tab)"));
  assert.deepEqual(header.map((a) => [a.getAttribute("href"), a.textContent]), [[url, "Pull request #2401 · merged"]]);
  assert.equal(toggleIn(kept.box, "ship-mcp").getAttribute("aria-label"), "Part 1 of 2 · do ship-mcp, 2/2 done, Pull request #2401 · merged");
  assert.ok(kept.card("ship-mcp").getAttribute("aria-label").includes(", pull request #2401, merged, after mcp. "), kept.card("ship-mcp").getAttribute("aria-label"));
  // Only the step still to open its pull request says so.
  assert.deepEqual(texts(kept.box).filter((t) => t.includes("not open yet")), ["Pull request not open yet", "Pull request not open yet"]);
  assert.equal(kept.said("ship-docs", "pull-state"), "Pull request not open yet");
  namedAsShown(kept.box, "resumed");
  fits(kept.box, kept.laid, "resumed");
  kept.box.remove();

  const older = liveBox(resumed(false));
  assert.deepEqual(older.links("ship-mcp"), []);
  assert.equal(older.said("ship-mcp", "pull-state"), "Pull request merged, its number not kept");
  assert.equal(older.box.querySelectorAll(".pg-part .pg-link").length, 0, "no header links to a pull request");
  assert.equal(toggleIn(older.box, "ship-mcp").getAttribute("aria-label"), "Part 1 of 2 · do ship-mcp, 2/2 done, Pull request merged, its number not kept");
  assert.ok(!texts(older.box).some((t) => t.includes("2401")), "no pull request is made up");
  assert.equal(texts(older.box).filter((t) => t.includes("not open yet")).length, 2, "only ship-docs says it isn't open, on its card and header");
  namedAsShown(older.box, "resumed without its pull request");
  fits(older.box, older.laid, "resumed without its pull request");
  older.box.remove();
}

async function detailsCases() {
  const first = "Lay out the plan view's parts, layers and arrows so that every step reads at full size with nothing cut off, however many steps the plan has.";
  const long = `${first} Then check it at 760 px.\n\n- parts\n- arrows`;
  const tasks = [
    task(101, "layout", "running", {
      prompt: long, target: "w1", shape: { checks: ["test", "lint"] },
      progress: {
        phase: "checking", text: "running check lint",
        activity: { tool_calls: 4, edits: 2, files: ["a.js"], idle_secs: 3, checks: [{ name: "test", status: "passed" }, { name: "lint", status: "running" }] },
      },
      card: {
        kind: "model", peer: "w1", started_ms: ago(9),
        model: { name: "gpt-5.1", from: "plan", default: true }, effort: { name: "high", from: "peer", default: true },
      },
    }),
    task(102, "docs", "waiting", {
      after: ["layout"], prompt: "Write the docs", shape: { checks: ["test"] },
      card: { kind: "model", model: { name: "claude-sonnet-5.5", from: "step", default: false }, effort: { name: "low", from: "step", default: false } },
    }),
    task(103, "review", "done", {
      after: ["layout"], prompt: "Review it.\n\nCheck the parts and the arrows.", finished_ms: ago(20),
      card: {
        kind: "model", peer: "w2", started_ms: ago(30), model: { name: "gpt-5.1-mini", from: "agent", default: true },
        checks: [{ name: "test", passed: true, millis: 3000 }, { name: "lint", passed: false, millis: 500 }],
      },
    }),
    // Kept from before its card was: the model its peer said did the work.
    task(104, "older", "done", { after: ["layout"], prompt: "Do the older thing", model: "gpt-5.1 (high reasoning)" }),
  ];
  const { box, laid, card, said } = liveBox(tasks);
  // What each does: the first sentence of its task, on two lines at most.
  const titles = (id) => card(id).querySelectorAll('text[data-role="title"]').map((t) => t.textContent);
  assert.equal(titles("layout").length, 2);
  assert.ok(titles("layout")[1].endsWith("…"), titles("layout")[1]);
  const shown = titles("layout").join(" ").slice(0, -1);
  assert.ok(shown.length > 40 && first.startsWith(shown), `"${shown}" starts its first sentence`);
  assert.deepEqual([titles("docs"), titles("review"), titles("older")], [["Write the docs"], ["Review it."], ["Do the older thing"]]);
  // Its checks: how each is going, the ones it asks for, or how each ended.
  assert.deepEqual(["layout", "docs", "review", "older"].map((id) => said(id, "checks")), [
    "Checks: test passed, lint running", "Checks: test", "Checks: test passed (3.0 s), lint failed (0.5 s)", "",
  ]);
  // Its model and effort as they resolve, saying which are defaults and whose; or the model
  // its peer said did the work.
  assert.deepEqual(["layout", "docs", "review", "older"].map((id) => said(id, "model")), [
    "Model gpt-5.1 (plan default) · effort high (peer default)",
    "Model claude-sonnet-5.5 · effort low",
    "Model gpt-5.1-mini (its agent's)",
    "Model gpt-5.1 (high reasoning)",
  ]);
  assert.ok(card("layout").getAttribute("aria-label")
    .endsWith(", Checks: test passed, lint running, Model gpt-5.1 (plan default) · effort high (peer default). Show its task"));
  namedAsShown(box, "details");

  // The whole task shows under its card on focus, and on hover after a moment; its card's
  // description says the same to screen readers: a desc, by reference, hidden, and out of the
  // card, in the drawing's defs, which are never drawn, so that it isn't part of what the card
  // shows.
  const tip = box.querySelector(".pg-tip");
  const desc = document.getElementById(card("layout").getAttribute("aria-describedby"));
  assert.deepEqual([desc.localName, desc.textContent, desc.getAttribute("aria-hidden"), desc.parentNode.localName],
    ["desc", long, "true", "defs"]);
  assert.ok(!card("layout").contains(desc));
  assert.deepEqual([tip.hidden, tip.getAttribute("aria-hidden")], [true, "true"]);
  const at = laid.cards.find((c) => c.id === "layout");
  card("layout").focus();
  await fire(card("layout"), "focus");
  assert.deepEqual([tip.hidden, tip.textContent, tip.getAttribute("data-step")], [false, long, "layout"]);
  assert.deepEqual([tip.style.top, tip.style.left], [`${at.y + at.h - 1}px`, `${at.x}px`], "under its card");
  // Escape hides it and leaves the dialog it is in open; another Escape is the dialog's.
  const escape = await fire(card("layout"), "keydown", { key: "Escape" });
  assert.ok(escape.defaultPrevented && tip.hidden, "Escape hides it");
  assert.ok(!(await fire(card("layout"), "keydown", { key: "Escape" })).defaultPrevented);
  await fire(card("layout"), "blur");
  card("review").focus();
  await fire(card("review"), "focus");
  assert.deepEqual([tip.hidden, tip.textContent], [false, "Review it.\n\nCheck the parts and the arrows."]);
  await fire(card("review"), "blur");
  assert.ok(tip.hidden);
  // A card that shows all of its task has nothing more to show.
  await fire(card("docs"), "focus");
  assert.ok(tip.hidden, "Write the docs is all of it");
  await fire(card("docs"), "blur");
  document.body.focus();
  await fire(card("layout"), "pointerenter");
  assert.ok(tip.hidden, "not at once on hover");
  await new Promise((resolve) => setTimeout(resolve, 450));
  assert.deepEqual([tip.hidden, tip.getAttribute("data-step")], [false, "layout"]);
  // The pointer can move onto it; it goes as the pointer leaves it.
  await fire(card("layout"), "pointerleave", { relatedTarget: tip });
  assert.ok(!tip.hidden, "the pointer moved onto it");
  await fire(tip, "pointerleave", { relatedTarget: card("docs") });
  assert.ok(tip.hidden);

  // Each card is as tall as its lines, nothing cut, at any width.
  for (const width of [150, 320, 760, 1440]) {
    box.clientWidth = width;
    fits(box, G.show(box, G.fromTasks(tasks), { label: "Plan 1", now: NOW, onActivate: () => {}, actionLabel: "Show its task" }), `${width} px`);
  }
  box.remove();

  // The plan editor's graph: what each step does, its checks, and the model and effort the
  // plan's text gives it, whole on focus.
  const text = [
    "model: gpt-5.1",
    "effort: high",
    "impl @w:app model=claude-sonnet-5.5 verify=test,lint Build it. Then test it.",
    "docs after impl @w:app Write the docs",
    "ok after docs approve @me Sign it off",
  ].join("\n");
  const editor = boxOf(760);
  const drawn = G.show(editor, G.fromText(text), { label: "Plan" });
  const line = (id, role) => nodeIn(editor, id).querySelectorAll(`text[data-role="${role}"]`).map((t) => t.textContent).join(" ");
  assert.deepEqual(["impl", "docs", "ok"].map((id) => [line(id, "title"), line(id, "checks"), line(id, "model"), line(id, "status")]), [
    ["Build it.", "Checks: test, lint", "Model claude-sonnet-5.5 · effort high (plan default)", ""],
    ["Write the docs", "", "Model gpt-5.1 (plan default) · effort high (plan default)", ""],
    ["Sign it off", "", "", ""],
  ]);
  await fire(nodeIn(editor, "impl"), "focus");
  assert.equal(editor.querySelector(".pg-tip").textContent, "Build it. Then test it.");
  fits(editor, drawn, "the editor's graph");
  editor.remove();
}

/// The height of the drawing in `box`, at 100%: its height and its viewBox's, which match.
function drawnIn(box) {
  const svgEl = box.querySelector(".pg-svg");
  const h = Number(svgEl.getAttribute("viewBox").split(" ")[3]);
  assert.equal(svgEl.getAttribute("height"), String(h), "drawn at 100%");
  return h;
}

async function fitCases() {
  const { pad, gapRow } = L.SIZE;
  const lowestCard = (laid) => Math.max(...laid.cards.map((c) => c.y + c.h));
  const lowestArrow = (list) => Math.max(...list.flatMap((a) => (a.points ?? []).map((pt) => pt.y)));
  const oneRow = (laid) => assert.deepEqual([...new Set(laid.cards.map((c) => c.row))], [0], "one row");

  // A plan of one step, as the UX check's one-row plan (#1395), in the graph dialog's width:
  // its drawing is as tall as its card and the margins over and under it, no taller.
  const box = boxOf(1358);
  const graph = G.fromText("fix-readme-provider-table @review-bot-3:app Fix the README's provider table");
  const one = G.show(box, graph, { label: "Plan 2" });
  oneRow(one);
  assert.equal(one.cards[0].y, pad);
  assert.equal(drawnIn(box), one.cards[0].y + one.cards[0].h + pad, "its card and the margins around it");
  assert.equal(one.height, drawnIn(box));
  // Its canvas is told how tall the drawing is (--pg-drawn: in the graph dialog, its least
  // height, ui/app.css), at 100% and zoomed in.
  const canvas = box.querySelector(".pg-canvas");
  assert.equal(canvas.style["--pg-drawn"], `${drawnIn(box)}px`);
  const zoomIn = box.querySelectorAll(".pg-zoom button").find((b) => b.getAttribute("aria-label") === "Zoom in");
  const h = drawnIn(box);
  await fire(zoomIn, "click");
  const zoomed = `${Math.round(h * 1.25)}px`;
  assert.deepEqual([canvas.style["--pg-drawn"], box.querySelector(".pg-svg").style.height], [zoomed, zoomed]);
  box.remove();

  // A row of steps in a chain: each arrow goes straight to the next card, none under the row, so
  // the drawing ends at the row's lowest card and the margin under it.
  const wide = boxOf(1358);
  const chain = G.show(wide, G.fromText("a @w:app one\nb after a @w:app two\nc after b @w:app three"), { label: "Chain" });
  oneRow(chain);
  assert.equal(drawnIn(wide), lowestCard(chain) + pad);

  // An arrow that goes under its row (a to c, past b's layer) keeps the room under the row it
  // takes, and so does an implied one, which shows on hover or focus.
  const under = G.show(wide, G.fromText("a @w:app one\nx @w:app two\nb after x @w:app three\nc after a,b @w:app four"), { label: "Under" });
  oneRow(under);
  assert.equal(lowestArrow(under.arrows), lowestCard(under) + gapRow / 2, "a to c goes under the row");
  assert.equal(drawnIn(wide), lowestCard(under) + gapRow / 2 + pad);
  const implied = G.show(wide, G.fromText("a @w:app one\nb after a @w:app two\nc after a,b @w:app three"), { label: "Implied" });
  oneRow(implied);
  assert.ok(lowestArrow(implied.arrows) <= lowestCard(implied), "the arrows drawn stay in the row");
  assert.equal(lowestArrow(implied.impliedArrows), lowestCard(implied) + gapRow / 2, "a to c, implied, goes under the row");
  assert.equal(drawnIn(wide), lowestCard(implied) + gapRow / 2 + pad);
  wide.remove();

  // Wrapped onto rows, the drawing ends at its last row; every card and arrow is inside it.
  const narrow = boxOf(760);
  const names = ["a", "b", "c", "d", "e", "f", "g", "h"];
  const rows = G.show(narrow, G.fromText(names.map((n, i) => `${n}${i ? ` after ${names[i - 1]}` : ""} @w:app step ${n}`).join("\n")), { label: "Rows" });
  assert.equal(new Set(rows.cards.map((c) => c.row)).size, 3);
  assert.equal(drawnIn(narrow), lowestCard(rows) + pad);
  assert.ok(lowestArrow(rows.arrows) <= lowestCard(rows), "every arrow is inside the drawing");
  narrow.remove();
}

/// The drawing's elements in `box`: the same objects while it changes in place.
const elementsIn = (box) => box.querySelectorAll(".pg-svg *");

async function tickCases() {
  // A running plan's graph drawn as of the page's clock: its running step says how long it has
  // run, kept up every 30 s. A tick changes the time on its card in place (#2332): every element
  // of the drawing stays, with the focus on it, and nothing is drawn again.
  const timers = [];
  const pending = () => timers.filter((t) => t.live);
  const [setTimer, clearTimer] = [sandbox.setTimeout, sandbox.clearTimeout];
  sandbox.setTimeout = (fn, ms) => timers.push({ fn, ms, live: true });
  sandbox.clearTimeout = (id) => {
    if (id) timers[id - 1].live = false;
  };
  sandbox.clockNow = NOW;
  vm.runInContext("globalThis.realNow = Date.now; Date.now = () => globalThis.clockNow;", sandbox);
  try {
    const tasks = [
      task(71, "design", "done", { finished_ms: ago(20), card: { kind: "model", peer: "w1", started_ms: ago(30) } }),
      task(72, "impl", "running", {
        after: ["design"], target: "w2", progress: { phase: "running", text: "editing src/lib.rs" },
        card: { kind: "model", peer: "w2", started_ms: ago(14) },
      }),
      task(73, "docs", "waiting", { after: ["impl"] }),
    ];
    const box = boxOf(1440);
    G.show(box, G.fromTasks(tasks), { label: "Plan 1", onActivate: () => {}, actionLabel: "Show its task" });
    const said = (id) => nodeIn(box, id).querySelectorAll('text[data-role="status"]').map((t) => t.textContent).join(" ");
    assert.equal(said("impl"), "Running on w2 for 14 min");
    assert.deepEqual(pending().map((t) => t.ms), [30_000]);
    nodeIn(box, "impl").focus();
    const before = elementsIn(box);
    sandbox.clockNow = NOW + 60_000;
    const tick = pending()[0];
    tick.live = false;
    tick.fn();
    assert.equal(said("impl"), "Running on w2 for 15 min");
    assert.match(nodeIn(box, "impl").getAttribute("aria-label"), /Running on w2 for 15 min/);
    const after = elementsIn(box);
    assert.ok(after.length === before.length && after.every((n, i) => n === before[i]), "every element of the drawing stays");
    assert.equal(document.activeElement, nodeIn(box, "impl"));
    assert.deepEqual(pending().map((t) => t.ms), [30_000], "and again in 30 s");

    // Only the view that shows is drawn. While the graph shows, the table isn't drawn as the
    // plan moves on; it is as it shows, with the latest.
    const radios = () => box.querySelectorAll('[role="radio"]');
    const view = (name) => fire(radios().find((r) => r.textContent === name), "click");
    const rows = () => box.querySelectorAll(".pg-table tbody tr").map((r) => r.children[0].textContent);
    assert.deepEqual(rows(), [], "the table isn't drawn while the graph shows");
    await view("Table");
    assert.deepEqual(rows(), ["design", "impl", "docs"]);
    // While the table shows, the graph isn't drawn as the plan moves on (a step is added); it
    // is as it shows again, with the latest, its first card focused as ever.
    const drawn = elementsIn(box);
    const grown = [...tasks, task(74, "ship", "waiting", { after: ["docs"] })];
    G.show(box, G.fromTasks(grown), { label: "Plan 1", onActivate: () => {}, actionLabel: "Show its task" });
    assert.deepEqual(rows(), ["design", "impl", "docs", "ship"]);
    assert.ok(elementsIn(box).every((n, i) => n === drawn[i]) && !nodeIn(box, "ship"), "the graph isn't drawn while the table shows");
    await view("Graph");
    assert.ok(nodeIn(box, "ship"), "drawn as it shows again");
    assert.ok(G.focusFirst(box));
    assert.equal(document.activeElement.getAttribute("data-step"), "design");
    // And the table waits again, while the graph shows.
    G.show(box, G.fromTasks(tasks), { label: "Plan 1", onActivate: () => {}, actionLabel: "Show its task" });
    assert.deepEqual(rows(), ["design", "impl", "docs", "ship"], "not drawn while the graph shows");
    await view("Table");
    assert.deepEqual(rows(), ["design", "impl", "docs"]);
    box.remove();
  } finally {
    vm.runInContext("Date.now = globalThis.realNow;", sandbox);
    Object.assign(sandbox, { setTimeout: setTimer, clearTimeout: clearTimer });
  }
}

const sections = {
  text: textCases, large: largeCases, live: liveCases, keys: keyCases, labels: labelCases,
  wrap: wrapCases, implied: impliedCases, whole: wholeCases, status: statusCases, waits: waitsCases,
  pulls: pullsCases, resumed: resumedCases, details: detailsCases, fit: fitCases,
  tick: tickCases, unaffected: unaffectedCases, opening: openingCases,
};
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
