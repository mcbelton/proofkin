// Cases for the plan view's layout (ui/plan-layout.js, issue #1399), run by tests/ui.rs in
// node, a section each. The layout has no DOM: it is loaded after app.js's functions
// (tests/app-loader.cjs), as the page loads it, and measures text with a fixed width per
// character, so every case gives the same numbers anywhere.
// - `parts`: plan 698's shape (19 steps in three parts, each ending in a pull request step) at
//   760 and 1440 px wide: no text under 12 px, no card overlapping another, the three parts in
//   plan order, part 1 open and parts 2 and 3 folded while part 1 runs (a finished part
//   folded, the next one open), Expand all and the user's own choices, the layers wrapped onto
//   rows, Tab and the arrow keys across wrapped rows, and every arrow ending at its step;
// - `implied`: plan 668's shape (22 after links: seven steps that each list every earlier
//   step, then a pull request step after the last): 7 arrows, 15 said to be implied, and a
//   hovered step's implied ones; a link that closes a cycle is set apart;
// - `fan`: a fan-out and fan-in plan: its parallel steps stacked in one layer, and each needed
//   arrow drawn once, one that skips a layer too;
// - `sizes`: never under 100%: long names and titles wrap so nothing is cut, a view narrower
//   than a card scrolls sideways, and a long plan grows downward.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp } = require("./app-loader.cjs");

const sandbox = loadApp({ console });
const source = fs.readFileSync(path.join(__dirname, "..", "ui", "plan-layout.js"), "utf8");
vm.runInContext(source, sandbox, { filename: "plan-layout.js" });
const L = vm.runInContext("planLayout", sandbox);
const plain = (value) => JSON.parse(JSON.stringify(value));
/// The page measures real text; the cases, a fixed width per character.
const measure = (text, font) => [...String(text)].length * font.size * (font.mono ? 0.62 : 0.56);

/// Steps from lines like a plan's: `name [after a,b] [apply=a] [approve|pr] what it does`.
function stepsOf(lines) {
  return lines.map((line) => {
    const words = line.split(" ");
    const s = { id: words.shift(), kind: "model", after: [], apply: null };
    const title = [];
    for (let i = 0; i < words.length; i += 1) {
      if (words[i] === "after") {
        i += 1;
        s.after = words[i].split(",");
      } else if (words[i].startsWith("apply=")) s.apply = words[i].slice("apply=".length);
      else if (words[i] === "approve") s.kind = "approval";
      else if (words[i] === "pr") Object.assign(s, { kind: "pr", pr: true });
      else title.push(words[i]);
    }
    return { ...s, title: title.join(" ") };
  });
}

const overlap = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
/// Whether straight line `s` ({ x, y, w, h }, across or down) goes through the inside of box `b`.
const crosses = (s, b) => (s.w === 0
  ? b.x < s.x && s.x < b.x + b.w && s.y < b.y + b.h && b.y < s.y + s.h
  : b.y < s.y && s.y < b.y + b.h && s.x < b.x + b.w && b.x < s.x + s.w);

/// What every layout must be: at 100%; every card and part header inside the canvas, none
/// overlapping another; no text under 12 px, each line as wide as its box lets it be, none cut;
/// and every drawn arrow straight lines across and down, through no card or header, from the
/// card of its step to the card of the step that runs after it.
function readable(laid, label) {
  assert.equal(laid.scale, 1, `${label}: at 100%`);
  const boxes = [
    ...laid.cards.map((c) => ({ ...c, what: `step ${c.id}` })),
    ...laid.parts.filter((p) => p.header).map((p) => ({ ...p.header, what: `part ${p.number}'s header` })),
  ];
  for (const b of boxes) {
    assert.ok(b.x >= 0 && b.y >= 0 && b.x + b.w <= laid.width && b.y + b.h <= laid.height,
      `${label}: ${b.what} is inside the canvas`);
    assert.ok(b.lines.length > 0, `${label}: ${b.what} says what it is`);
    for (const line of b.lines) {
      const said = `${label}: ${b.what}'s "${line.text}"`;
      assert.ok(line.size >= 12, `${said} is ${line.size} px`);
      assert.ok(measure(line.text, line) <= line.maxWidth, `${said} is wider than its line`);
      assert.ok(line.x >= 0 && line.x + line.maxWidth <= b.w, `${said} goes out of its box`);
      assert.ok(line.top >= 0 && line.top + line.lineHeight <= b.h, `${said} is cut at the bottom`);
      assert.ok(!line.text.includes("…"), `${said} is cut short`);
    }
  }
  boxes.forEach((a, i) => {
    for (const b of boxes.slice(i + 1)) assert.ok(!overlap(a, b), `${label}: ${a.what} and ${b.what} overlap`);
  });
  const card = new Map(laid.cards.map((c) => [c.id, c]));
  for (const arrow of laid.arrows) {
    const name = `${label}: the arrow ${arrow.from} -> ${arrow.to}`;
    if (!arrow.points) {
      assert.ok(!card.has(arrow.from) || !card.has(arrow.to), `${name} isn't drawn`);
      continue;
    }
    const [s, t] = [card.get(arrow.from), card.get(arrow.to)];
    const [first, last] = [arrow.points[0], arrow.points.at(-1)];
    assert.ok(arrow.leaves === "right"
      ? first.x === s.x + s.w && first.y > s.y && first.y < s.y + s.h
      : arrow.leaves === "bottom" && first.y === s.y + s.h && first.x > s.x && first.x < s.x + s.w,
    `${name} starts on its step's card (${arrow.leaves})`);
    assert.ok(arrow.enters === "left"
      ? last.x === t.x && last.y > t.y && last.y < t.y + t.h
      : arrow.enters === "top" && last.y === t.y && last.x > t.x && last.x < t.x + t.w,
    `${name} ends at its step (${arrow.enters})`);
    for (let i = 1; i < arrow.points.length; i += 1) {
      const [p, q] = [arrow.points[i - 1], arrow.points[i]];
      assert.ok(p.x === q.x || p.y === q.y, `${name} goes straight across or down`);
      const line = { x: Math.min(p.x, q.x), y: Math.min(p.y, q.y), w: Math.abs(q.x - p.x), h: Math.abs(q.y - p.y) };
      for (const b of boxes) assert.ok(!crosses(line, b), `${name} goes through ${b.what}`);
    }
    assert.ok(arrow.points.every((pt) => pt.x >= 0 && pt.x <= laid.width && pt.y >= 0 && pt.y <= laid.height),
      `${name} stays in the canvas`);
    assert.match(arrow.d, /^M[\d.]+ [\d.]+( L[\d.]+ [\d.]+)+$/, `${name}'s path`);
  }
}

/// Plan 698's shape: three parts, each ending in a pull request step, with steps that also
/// list a step another path already implies.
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

function partsCases() {
  const steps = stepsOf(PLAN_698);
  assert.equal(steps.length, 19);
  const arrowNames = (list) => plain(list.map((a) => `${a.from}->${a.to}`));
  // Part 1 runs: its first two steps are done and its review is running; nothing else started.
  const running = Object.fromEntries(steps.map((s, i) => [s.id, i < 2 ? "done" : i === 2 ? "running" : "waiting"]));
  for (const width of [760, 1440]) {
    const at = `${width} px`;
    const laid = L.layout(steps, { width, measure, status: running });
    readable(laid, at);
    assert.equal(laid.width, width, `${at}: as wide as the view, nothing to scroll sideways`);
    // Three parts in plan order: each pull request step with the steps that lead to it.
    assert.deepEqual(plain(laid.parts.map((p) => [p.number, p.pr, p.steps])), [
      [1, "layout-pr", ["layout", "layout-check", "layout-review", "layout-fix", "layout-docs", "layout-signoff", "layout-pr"]],
      [2, "draw-pr", ["draw", "draw-check", "draw-review", "draw-fix", "draw-signoff", "draw-pr"]],
      [3, "wire-pr", ["wire", "wire-docs", "wire-check", "wire-review", "wire-signoff", "wire-pr"]],
    ]);
    const heads = laid.parts.map((p) => p.header);
    assert.ok(heads[0].y < heads[1].y && heads[1].y < heads[2].y, `${at}: the parts go down the page in plan order`);
    assert.deepEqual(plain(heads.map((h) => h.label)), [
      "Part 1 of 3 · pull request layout-pr: 7 steps · 1 running, 4 waiting, 2 done",
      "Part 2 of 3 · pull request draw-pr: 6 steps · after part 1 · 6 waiting",
      "Part 3 of 3 · pull request wire-pr: 6 steps · after part 2 · 6 waiting",
    ]);
    // While part 1 runs it is open; parts 2 and 3, not reached yet, are folded to their header.
    assert.deepEqual(plain(laid.parts.map((p) => [p.state, p.open])), [["active", true], ["waiting", false], ["waiting", false]]);
    assert.deepEqual(plain(laid.cards.map((c) => c.id)), plain(laid.parts[0].steps));
    const lowest = Math.max(...laid.cards.map((c) => c.y + c.h));
    assert.ok(heads[1].y > lowest, `${at}: the folded parts come after part 1's steps`);
    // Its layers wrap onto rows like text, as many as fit the width, and the cards share it.
    assert.deepEqual(plain(laid.parts[0].layers),
      [["layout"], ["layout-check"], ["layout-review"], ["layout-fix"], ["layout-docs"], ["layout-signoff"], ["layout-pr"]]);
    assert.equal(laid.columns, width === 760 ? 3 : 6);
    for (const c of laid.cards) {
      assert.equal(c.slot, c.layer % laid.columns, `${at}: ${c.id} is in its place in its row`);
      assert.equal(c.row, Math.floor(c.layer / laid.columns), `${at}: ${c.id} wrapped onto its row`);
      assert.ok(c.w >= L.SIZE.minW, `${at}: ${c.id} is ${c.w} px wide`);
    }
    const right = Math.max(...laid.cards.map((c) => c.x + c.w));
    assert.ok(right <= width - L.SIZE.pad && right > width - L.SIZE.pad - laid.columns, `${at}: the cards share the width (${right})`);
    // Part 1's needed arrows are drawn, a wrapped one from a card's bottom to the next row's
    // card's top; the arrow into folded part 2 isn't.
    const drawn = laid.arrows.filter((a) => a.points);
    assert.deepEqual(arrowNames(drawn), [
      "layout->layout-check", "layout-check->layout-review", "layout-review->layout-fix",
      "layout-fix->layout-docs", "layout-docs->layout-signoff", "layout-signoff->layout-pr",
    ]);
    assert.deepEqual(plain(drawn.filter((a) => a.wrap).map((a) => [a.from, a.leaves, a.to, a.enters])), width === 760
      ? [["layout-review", "bottom", "layout-fix", "top"], ["layout-signoff", "bottom", "layout-pr", "top"]]
      : [["layout-signoff", "bottom", "layout-pr", "top"]]);
    assert.deepEqual(plain(laid.arrows.find((a) => a.to === "draw")), {
      from: "layout-pr", to: "draw", kind: "after", style: "dotted", cross: true, wrap: false,
      leaves: null, enters: null, points: null, d: null,
    });
    assert.equal(laid.impliedText, "3 implied arrows hidden");
    assert.deepEqual(plain(laid.implied.map((l) => l.text)), [
      "layout-review runs after layout: implied by layout → layout-check → layout-review",
      "layout-fix builds on layout's work: implied by layout → layout-check → layout-review → layout-fix",
      "draw-fix builds on draw's work: implied by draw → draw-check → draw-review → draw-fix",
    ]);
    // Tab: part 1's header, its steps in plan order, then the folded parts' headers.
    assert.deepEqual(plain(laid.tabOrder), [
      { type: "part", key: "layout-pr" },
      ...plain(laid.parts[0].steps).map((id) => ({ type: "step", id })),
      { type: "part", key: "draw-pr" },
      { type: "part", key: "wire-pr" },
    ]);
    assert.deepEqual([laid.first, laid.last], ["layout", "layout-pr"]);
    // The arrow keys follow the drawn arrows, onto the next row where they wrap.
    const card = (id) => laid.cards.find((c) => c.id === id);
    const [from, to] = width === 760 ? ["layout-review", "layout-fix"] : ["layout-signoff", "layout-pr"];
    assert.equal(card(from).keys.ArrowRight, to, `${at}: Right follows the arrow onto the next row`);
    assert.equal(card(to).keys.ArrowLeft, from, `${at}: Left goes back along it`);
    assert.equal(card("layout").keys.ArrowRight, "layout-check", "along the drawn arrow, not an implied one");
    assert.equal(card("layout-fix").keys.ArrowLeft, "layout-review");
    assert.equal(card("layout-pr").keys.ArrowRight, null, "part 2 is folded");
    assert.deepEqual([card("layout-check").keys.ArrowDown, card("layout-check").keys.ArrowUp], [null, null]);

    // Expand all opens every part: all 19 steps and every needed arrow, between parts too.
    const all = L.layout(steps, { width, measure, status: running, expandAll: true });
    readable(all, `${at}, Expand all`);
    assert.deepEqual(plain(all.parts.map((p) => p.open)), [true, true, true]);
    assert.equal(all.cards.length, 19);
    assert.equal(all.arrows.length, 19, "22 links, 3 of them implied");
    assert.ok(all.arrows.every((a) => a.points), `${at}: every needed arrow is drawn`);
    assert.ok(all.height > laid.height, "it grows downward");
    assert.deepEqual(arrowNames(all.arrows.filter((a) => a.cross)), ["layout-pr->draw", "draw-pr->wire", "draw-pr->wire-docs"]);
    assert.ok(all.arrows.filter((a) => a.cross).every((a) => a.leaves === "bottom" && a.enters === "top"));
    // Solid where a step builds on the other's work (apply), dotted where it only runs after it.
    assert.deepEqual(arrowNames(all.arrows.filter((a) => a.style === "solid")), ["layout->layout-check", "draw->draw-check", "wire->wire-check"]);
    assert.ok(all.arrows.every((a) => a.style === (a.kind === "apply" ? "solid" : "dotted")));
    const open = (id) => all.cards.find((c) => c.id === id);
    assert.equal(open("layout-pr").keys.ArrowRight, "draw", "Right follows the arrow into the next part");
    assert.equal(open("draw").keys.ArrowLeft, "layout-pr");
    // The parallel steps of part 3 are stacked in their layer.
    assert.deepEqual(plain(all.parts[2].layers[0]), ["wire", "wire-docs"]);
    assert.equal(open("wire-docs").x, open("wire").x);
    assert.ok(open("wire-docs").y >= open("wire").y + open("wire").h + L.SIZE.gapY);
    assert.deepEqual([open("wire").keys.ArrowDown, open("wire-docs").keys.ArrowUp], ["wire-docs", "wire"]);
    assert.equal(open("wire-check").keys.ArrowLeft, "wire");
    assert.equal(plain(all.tabOrder).filter((t) => t.type === "step").length, 19);

    // The user's own choices win: part 3 opened and part 1 folded; part 2 folded under Expand all.
    const chosen = L.layout(steps, { width, measure, status: running, open: { "wire-pr": true, "layout-pr": false } });
    readable(chosen, `${at}, part 3 opened`);
    assert.deepEqual(plain(chosen.parts.map((p) => [p.open, p.chosen])), [[false, false], [false, null], [true, true]]);
    assert.deepEqual(plain(chosen.cards.map((c) => c.id)), plain(chosen.parts[2].steps));
    const folded = L.layout(steps, { width, measure, status: running, expandAll: true, open: new Map([["draw-pr", false]]) });
    readable(folded, `${at}, part 2 folded`);
    assert.deepEqual(plain(folded.parts.map((p) => p.open)), [true, false, true]);
  }

  // Once part 1 is finished it folds, and part 2 opens: while it runs, and before its first
  // step starts, as the plan's next part.
  for (const started of [1, 0]) {
    const status = Object.fromEntries(steps.map((s, i) => [s.id, i < 7 ? "done" : i < 7 + started ? "running" : "waiting"]));
    const laid = L.layout(steps, { width: 760, measure, status });
    readable(laid, `part 2 with ${started} step started`);
    assert.deepEqual(plain(laid.parts.map((p) => [p.state, p.open])), [["done", false], ["active", true], ["waiting", false]]);
    assert.equal(laid.parts[0].header.label, "Part 1 of 3 · pull request layout-pr: 7 steps · 7 done");
    assert.deepEqual(plain(laid.cards.map((c) => c.id)), plain(laid.parts[1].steps));
  }
  // A plan that isn't running (the plan editor's) has every part open.
  const editing = L.layout(steps, { width: 760, measure });
  readable(editing, "not running");
  assert.deepEqual(plain(editing.parts.map((p) => [p.state, p.open])), [[null, true], [null, true], [null, true]]);
}

function impliedCases() {
  // Plan 668's shape: seven steps that each list every earlier step, then a pull request
  // step after the last.
  const steps = [];
  for (let i = 1; i <= 7; i += 1) steps.push({ id: `s${i}`, kind: "model", title: `Step ${i}`, after: steps.map((s) => s.id) });
  steps.push({ id: "ship", kind: "pr", pr: true, title: "Open the pull request", after: ["s7"] });
  assert.equal(steps.reduce((sum, s) => sum + s.after.length, 0), 22, "22 after links");
  const laid = L.layout(steps, { width: 1440, measure });
  readable(laid, "plan 668");
  // One part, so no part header.
  assert.deepEqual(plain(laid.parts.map((p) => [p.pr, p.header, p.open])), [["ship", null, true]]);
  assert.ok(laid.tabOrder.every((t) => t.type === "step"));
  // 7 arrows: those no other path implies, each dotted (it only runs after the other).
  assert.deepEqual(plain(laid.arrows.map((a) => `${a.from}->${a.to}`)), ["s1->s2", "s2->s3", "s3->s4", "s4->s5", "s5->s6", "s6->s7", "s7->ship"]);
  assert.ok(laid.arrows.every((a) => a.style === "dotted" && a.points));
  // 15 said to be implied, and listed for Show every dependency: each link is an arrow or one.
  assert.equal(laid.implied.length, 15);
  assert.equal(laid.impliedText, "15 implied arrows hidden");
  const every = [...laid.arrows, ...laid.implied].map((l) => `${l.from}->${l.to}`).sort();
  assert.deepEqual(every, steps.flatMap((s) => s.after.map((a) => `${a}->${s.id}`)).sort());
  // A hovered or focused step lists its own: the ones it runs after and that run after it.
  const card = (id) => laid.cards.find((c) => c.id === id);
  assert.deepEqual(plain(card("s4").implied.map((l) => l.text)), [
    "s4 runs after s1: implied by s1 → s2 → s3 → s4",
    "s4 runs after s2: implied by s2 → s3 → s4",
    "s6 runs after s4: implied by s4 → s5 → s6",
    "s7 runs after s4: implied by s4 → s5 → s6 → s7",
  ]);
  assert.deepEqual(plain(card("s4").implied[0]), {
    from: "s1", to: "s4", kind: "after", via: ["s2", "s3"], text: "s4 runs after s1: implied by s1 → s2 → s3 → s4",
  });
  assert.deepEqual(plain(card("ship").implied), []);

  // A link that closes a cycle (the plan check refuses one) is set apart, not drawn.
  const cycle = L.layout(stepsOf(["a after b One", "b after a Two"]), { width: 760, measure });
  readable(cycle, "a cycle");
  assert.deepEqual(plain(cycle.cards.map((c) => c.id)), ["a", "b"]);
  assert.deepEqual(plain(cycle.arrows.map((a) => `${a.from}->${a.to}`)), ["a->b"]);
  assert.deepEqual(plain(cycle.back), [{ from: "b", to: "a", kind: "after" }]);
}

function fanCases() {
  const steps = stepsOf([
    "plan Plan the work",
    "a1 after plan Build part one",
    "a2 after plan Build part two",
    "a3 after plan Build part three",
    "a4 after plan Build part four",
    "docs after plan Write the docs",
    "join after a1,a2,a3,a4,plan Put the parts together",
    "ship after join,docs pr Open the pull request",
  ]);
  for (const width of [760, 1440]) {
    const at = `the fan at ${width} px`;
    const laid = L.layout(steps, { width, measure });
    readable(laid, at);
    // The parallel steps are stacked in one layer: in one place across, one under another.
    assert.deepEqual(plain(laid.parts[0].layers), [["plan"], ["a1", "a2", "a3", "a4", "docs"], ["join"], ["ship"]]);
    const stacked = laid.cards.filter((c) => c.layer === 1);
    assert.deepEqual(plain(stacked.map((c) => [c.id, c.stack])), [["a1", 0], ["a2", 1], ["a3", 2], ["a4", 3], ["docs", 4]]);
    stacked.forEach((c, i) => {
      assert.equal(c.x, stacked[0].x, `${at}: ${c.id} is in its layer's place`);
      if (i) assert.ok(c.y >= stacked[i - 1].y + stacked[i - 1].h + L.SIZE.gapY, `${at}: ${c.id} is under ${stacked[i - 1].id}`);
    });
    // Each needed arrow is drawn once, the one from docs past join too; plan -> join is implied.
    const drawn = plain(laid.arrows.filter((a) => a.points).map((a) => `${a.from}->${a.to}`));
    assert.deepEqual(drawn, [
      "plan->a1", "plan->a2", "plan->a3", "plan->a4", "plan->docs",
      "a1->join", "a2->join", "a3->join", "a4->join", "docs->ship", "join->ship",
    ]);
    assert.equal(new Set(drawn).size, drawn.length);
    assert.equal(laid.arrows.length, drawn.length);
    assert.deepEqual(plain(laid.implied.map((l) => l.text)), ["join runs after plan: implied by plan → a1 → join"]);
    assert.equal(laid.impliedText, "1 implied arrow hidden");
    // Up and Down move in the stack; Right and Left follow the arrows.
    const card = (id) => laid.cards.find((c) => c.id === id);
    assert.equal(card("plan").keys.ArrowRight, "a1");
    assert.deepEqual([card("a1").keys.ArrowUp, card("a1").keys.ArrowDown], [null, "a2"]);
    assert.deepEqual([card("a4").keys.ArrowDown, card("docs").keys.ArrowDown], ["docs", null]);
    assert.deepEqual([card("a3").keys.ArrowLeft, card("a3").keys.ArrowRight], ["plan", "join"]);
    assert.equal(card("docs").keys.ArrowRight, "ship");
    assert.equal(card("join").keys.ArrowLeft, "a1", "back along the arrow nearest its place in the stack");
    assert.equal(card("ship").keys.ArrowLeft, "join", "back along the arrow from the nearest layer");
    assert.deepEqual(plain(laid.tabOrder.map((t) => t.id)), ["plan", "a1", "a2", "a3", "a4", "docs", "join", "ship"]);
  }

  // In a view one card wide, each layer is a row: arrows leave a card with another stacked
  // under it by the gap beside it, reach a card with another over it the same way, and go
  // down the left margin past a row between them, crossing no card.
  const narrow = L.layout(stepsOf([
    "a Start",
    "x Start too",
    "b after a Build",
    "c after a Test",
    "d after b,c,x Finish",
  ]), { width: 320, measure });
  readable(narrow, "one card wide");
  assert.equal(narrow.columns, 1);
  assert.deepEqual(plain(narrow.parts[0].layers), [["a", "x"], ["b", "c"], ["d"]]);
  assert.deepEqual(plain(narrow.arrows.map((a) => [`${a.from}->${a.to}`, a.wrap, a.points.length > 2])), [
    ["a->b", true, true], ["a->c", true, true], ["x->d", true, true], ["b->d", true, true], ["c->d", true, false],
  ]);
  const cardOf = (id) => narrow.cards.find((c) => c.id === id);
  assert.deepEqual([cardOf("a").keys.ArrowRight, cardOf("a").keys.ArrowDown, cardOf("x").keys.ArrowRight], ["b", "x", "d"]);
  assert.equal(cardOf("d").keys.ArrowLeft, "b");
}

function sizesCases() {
  const name = "implement-the-plan-view-layout-with-parts-and-wrapped-rows";
  const title = "Lay out the plan view's parts, layers and arrows so that every step reads at full size with nothing cut off";
  const steps = [
    { id: "start", kind: "model", title: "Start", after: [] },
    { id: name, kind: "model", title, after: ["start"], lines: ["@bob:app · gpt-5.1 · verify test,lint"] },
  ];
  for (const width of [150, 320, 760]) {
    const at = `${width} px`;
    const laid = L.layout(steps, { width, measure, status: { start: "done", [name]: "running" } });
    readable(laid, at);
    assert.equal(laid.width, Math.max(width, 2 * L.SIZE.pad + L.SIZE.minW), `${at}: never narrower than a card, so a narrow view scrolls sideways`);
    const c = laid.cards.find((x) => x.id === name);
    const text = (role) => plain(c.lines.filter((l) => l.role === role).map((l) => l.text));
    // Its long name wraps onto lines that give it back whole, and so do its title and lines.
    assert.ok(text("name").length > 1, `${at}: the long name wraps`);
    assert.equal(text("name").join(""), name);
    assert.equal(text("title").join(" "), title);
    assert.deepEqual(text("kind"), ["Model step"]);
    assert.deepEqual(text("status"), ["Running"]);
    assert.equal(text("line").join(" "), "@bob:app · gpt-5.1 · verify test,lint");
    // The card is as tall as its lines need.
    const lastLine = c.lines.at(-1);
    assert.equal(c.h, lastLine.top + lastLine.lineHeight + L.SIZE.cardY);
  }
  // A long plan grows downward to scroll, at 100%: thirty steps in rows of three at 760 px.
  const chain = Array.from({ length: 30 }, (_, i) => ({
    id: `c${i + 1}`, kind: "model", title: `Step ${i + 1}`, after: i ? [`c${i}`] : [],
  }));
  const long = L.layout(chain, { width: 760, measure });
  readable(long, "30 steps");
  assert.deepEqual([long.width, long.columns, Math.max(...long.cards.map((c) => c.row))], [760, 3, 9]);
  assert.ok(long.height > long.width, `it grows downward: ${long.height} px`);
  assert.throws(() => L.layout(chain, { width: 760 }), /measure/);
  assert.throws(() => L.layout(chain, { width: 0, measure }), /width/);
}

const sections = { parts: partsCases, implied: impliedCases, fan: fanCases, sizes: sizesCases };
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve()
  .then(() => sections[section]())
  .then(() => console.log(`ok: ${section}`), (err) => {
    console.error(err);
    process.exit(1);
  });
