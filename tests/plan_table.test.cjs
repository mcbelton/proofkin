// Cases for the plan graph's Table tab (ui/plan-graph.js, #1399), run by tests/ui.rs one section
// at a time in node: the scripts are loaded after app.js's functions (tests/app-loader.cjs), as
// the page loads them, on the small fake page of tests/fake-page.cjs, and ui/app.css's rules are
// applied to what the table draws as the browser applies them (the most specific rule that
// matches an element, or its parent's for a property that inherits). Each prints "ok: <section>".
// - `names`: step names stay whole on one line in Step and Depends on (own-status never breaks
//   at its hyphen): each a text of its own that doesn't wrap, with ", " between names where the
//   cell may wrap, and in Depends on, the one column for what a step runs after and applies
//   (#1539), the step whose work it applies marked "(applies)", whole too; in a running plan's
//   table, the plan editor's and a saved run's;
// - `models`: the Model column shows each step's model and effort as they resolve, saying which
//   are defaults ("claude-opus-5.5 · high (default)"), each whole, or the model its peer said
//   did the work; "—" for a step that runs no model;
// - `words`: a status and a problem wrap between their words only, each word whole on one line
//   (a step's or a peer's name in them never wraps at its hyphen, #1395); a run of over 48
//   characters without a space may still break;
// - `fit`: the table scrolls in its own box (a region Tab stops on, named by its caption), its
//   header row and Step column kept in view; every cell stays a table cell, so nothing spills
//   past its row; a status shows in full, wrapping between its words; the links are an icon
//   button named for what it does and the step's issue and pull request by number, each in a
//   new tab; drawn again as the plan moves on, the focus stays where it was.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, document, fire } = require("./fake-page.cjs");

const ui = path.join(__dirname, "..", "ui");
const sandbox = loadApp({ document, Node, setTimeout, clearTimeout, console });
for (const file of ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js"]) {
  vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
}
const G = vm.runInContext("planGraph", sandbox);

// ---------- ui/app.css, as the browser applies it ----------

/// ui/app.css's rules, in order, outside its @media blocks (which apply only sometimes): each
/// rule's selectors and declarations.
const RULES = (() => {
  const css = fs.readFileSync(path.join(ui, "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [];
  for (let at = 0; at < css.length;) {
    const open = css.indexOf("{", at);
    if (open < 0) break;
    let close = open + 1;
    for (let depth = 1; depth && close < css.length; close += 1) depth += css[close] === "{" ? 1 : css[close] === "}" ? -1 : 0;
    const head = css.slice(at, open).trim();
    if (!head.startsWith("@")) {
      const declarations = new Map();
      for (const d of css.slice(open + 1, close - 1).split(";")) {
        const colon = d.indexOf(":");
        if (colon > 0) declarations.set(d.slice(0, colon).trim(), d.slice(colon + 1).trim());
      }
      rules.push({ selectors: head.split(",").map((s) => s.trim()), declarations });
    }
    at = close;
  }
  return rules;
})();

/// The properties these cases read that an element takes from its parent when no rule sets them.
const INHERITED = new Set(["white-space", "overflow-wrap", "word-break"]);

/// How specific selector `sel` is: its ids, then its classes, attributes and states, then tags.
function specificity(sel) {
  const bare = sel.replace(/\[[^\]]*\]/g, "[]");
  const ids = (bare.match(/#[\w-]+/g) ?? []).length;
  const classes = (bare.match(/\.[\w-]+|\[\]|:(?!not\()[\w-]+/g) ?? []).length;
  const tags = (bare.match(/(?:^|[\s>+~(])[a-z][\w-]*/gi) ?? []).length;
  return ids * 10000 + classes * 100 + tags;
}

/// Whether `el` matches selector `sel`. The fake page reads no states (:hover) nor child or
/// sibling combinators: a rule with one doesn't apply to what these cases look at.
function matches(el, sel) {
  try {
    return el.matches(sel);
  } catch {
    return false;
  }
}

/// The value ui/app.css gives property `prop` on `el`: that of the most specific rule matching
/// it (an !important one first, the last of equal ones), else, for a property that inherits, its
/// parent's; null where no rule sets it.
function cssOf(el, prop) {
  // Which of two rules' [important, specificity, order] wins: the first where they differ.
  const beats = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
  for (let n = el; n instanceof Element; n = INHERITED.has(prop) ? n.parentNode : null) {
    let best = null;
    RULES.forEach((rule, order) => {
      const value = rule.declarations.get(prop);
      if (value == null) return;
      for (const sel of rule.selectors.filter((s) => matches(n, s))) {
        const rank = [/!important$/.test(value) ? 1 : 0, specificity(sel), order];
        if (!best || beats(rank, best.rank) >= 0) best = { rank, value: value.replace(/\s*!important$/, "") };
      }
    });
    if (best) return best.value;
  }
  return null;
}

/// What `el` says, in the pieces the page lays out: each text with the element it is in.
const texts = (el) => el.childNodes.flatMap((c) => (c instanceof Element ? texts(c) : [{ text: c.textContent, in: el }]));

// ---------- the table ----------

/// The time the cases are drawn as of (show's `now`), and the time `minutes` before it.
const NOW = Date.UTC(2026, 11, 8, 10, 0, 0);
const ago = (minutes) => NOW - minutes * 60_000;

/// A task as GET /api/tasks gives a step of running plan 1399.
const task = (id, step, status, more = {}) => ({
  id, plan: 1399, step, status, target: "w1", prompt: `Do ${step}.`, provider: "copilot", started_ms: ago(60), ...more,
});

/// `graph` drawn with `opts` in a new box 900 px wide and shown as the table: the box, the
/// table's box, its column names, and a step's row and its cell under a column.
async function tableOf(graph, opts = {}) {
  const box = new Element("div");
  box.clientWidth = 900;
  document.body.append(box);
  G.show(box, graph, { now: NOW, ...opts });
  await fire(box.querySelectorAll('[role="radio"]').find((r) => r.textContent === "Table"), "click");
  const tableBox = box.querySelector(".pg-table-box");
  assert.ok(!tableBox.hidden, "the table shows");
  const heads = () => tableBox.querySelectorAll("thead th").map((h) => h.textContent);
  const row = (id) => tableBox.querySelectorAll("tbody tr").find((r) => r.getAttribute("data-step") === id);
  const cell = (id, head) => {
    assert.ok(heads().includes(head), `the table has ${head}`);
    return row(id).children[heads().indexOf(head)];
  };
  return { box, tableBox, heads, row, cell };
}

/// That `cell` (`at` names it) says `names`, each whole on one line: a text of its own that
/// doesn't wrap, with ", " between them, where the cell may wrap; "—" when there are none.
function wholeNames(cell, names, at) {
  const pieces = texts(cell);
  assert.deepEqual(pieces.map((p) => p.text), names.length ? names.flatMap((n, i) => (i ? [", ", n] : [n])) : ["—"], at);
  for (const p of pieces.filter((x) => names.includes(x.text))) {
    assert.equal(cssOf(p.in, "white-space"), "nowrap", `${at}: ${p.text} wraps, at its hyphen or anywhere`);
  }
}

/// That `cell` (`at` names it), a step's Depends on, has each step's name, and the "(applies)"
/// that marks the one whose work it applies, whole on one line: texts of their own that don't
/// wrap, with ", " between the steps and " " before the mark, where the cell may wrap; or "—"
/// alone.
function wholeDeps(cell, at) {
  const pieces = texts(cell);
  if (cell.textContent === "—") {
    assert.deepEqual(pieces.map((p) => [p.text, p.in]), [["—", cell]], at);
    return;
  }
  pieces.forEach((p, i) => {
    if (i % 2) assert.ok([", ", " "].includes(p.text) && p.in === cell, `${at}: "${p.text}" is between names, where the cell may wrap`);
    else assert.equal(cssOf(p.in, "white-space"), "nowrap", `${at}: ${p.text} wraps, at its hyphen or anywhere`);
  });
}

/// A running plan whose step names have hyphens: one runs after two steps, one applies
/// another's work, and its pull request step is open.
function hyphenated() {
  return [
    task(1, "plan-view-data", "done", { finished_ms: ago(40), card: { peer: "w1", started_ms: ago(55) } }),
    task(2, "plan-layout", "done", { after: ["plan-view-data"], finished_ms: ago(20), card: { peer: "w2", started_ms: ago(39) } }),
    task(3, "own-status", "running", {
      after: ["plan-view-data", "plan-layout"], target: "w2", shape: { apply: "plan-layout", checks: ["unit-tests", "lint"] },
      issue: { number: 1399, url: "https://github.com/o/r/issues/1399" },
      progress: { phase: "running", text: "editing ui/plan-graph.js", attempt: 2, attempts: 3 },
      card: { peer: "w2", started_ms: ago(14) - 20_000, attempt: 1, attempts: 3 },
    }),
    task(4, "own-status-review", "waiting", { after: ["own-status"], shape: { apply: "own-status" } }),
    task(5, "ship-it", "running", {
      after: ["own-status-review"], pull_request: true, target: "w1", pull: { number: 1528, url: "https://github.com/o/r/pull/1528" },
      progress: { phase: "pull_request", waiting: "merge", text: "ready to merge" },
      card: { kind: "pr", peer: "w1", started_ms: ago(5), waits: [{ kind: "merge", since_ms: ago(1) }], pull: { state: "open", ci: "passing" } },
    }),
  ];
}

async function namesCases() {
  // A running plan's table: each name whole in its Step cell, and in each Depends on cell it is
  // in, where the step whose work a step applies is marked "(applies)", whole too.
  const tasks = hyphenated();
  const page = await tableOf(G.fromTasks(tasks), { label: "Plan 1399", onActivate: () => {}, actionLabel: "Show its task" });
  for (const t of tasks) {
    wholeNames(page.cell(t.step, "Step"), [t.step], `step ${t.step}'s name`);
    wholeDeps(page.cell(t.step, "Depends on"), `what ${t.step} depends on`);
  }
  assert.deepEqual(tasks.map((t) => page.cell(t.step, "Depends on").textContent), [
    "—", "plan-view-data", "plan-view-data, plan-layout (applies)", "own-status (applies)", "own-status-review",
  ]);
  // So are the checks it asks for.
  wholeNames(page.cell("own-status", "Checks"), ["unit-tests", "lint"], "own-status's checks");
  page.box.remove();

  // The plan editor's table, from the plan's text, where a step that applies the work of one it
  // doesn't run after names it last; and a saved run's.
  const text = [
    "plan-view-data @w:app Gather the data",
    "plan-layout after plan-view-data @w:app Lay it out",
    "own-status after plan-view-data,plan-layout @w:app apply=plan-layout Show its status",
    "own-status-docs after own-status @w:app apply=plan-layout Document it",
  ].join("\n");
  const editor = await tableOf(G.fromText(text), { label: "Plan", onActivate: () => {}, actionLabel: "Go to its line" });
  wholeNames(editor.cell("own-status", "Step"), ["own-status"], "the editor's step name");
  const ids = ["plan-view-data", "own-status", "own-status-docs"];
  assert.deepEqual(ids.map((id) => editor.cell(id, "Depends on").textContent),
    ["—", "plan-view-data, plan-layout (applies)", "own-status, plan-layout (applies)"]);
  for (const id of ids) wholeDeps(editor.cell(id, "Depends on"), `what the editor's ${id} depends on`);
  editor.box.remove();
  const run = await tableOf(G.fromSteps([
    { id: "plan-view-data", kind: "model", target: "@w:app", status: "done" },
    { id: "own-status", kind: "model", target: "@w:app", status: "failed", after: ["plan-view-data"], apply: "plan-view-data" },
  ]), { label: "The run's steps" });
  wholeNames(run.cell("own-status", "Step"), ["own-status"], "a saved run's step name");
  assert.equal(run.cell("own-status", "Depends on").textContent, "plan-view-data (applies)");
  wholeDeps(run.cell("own-status", "Depends on"), "what a saved run's step depends on");
  run.box.remove();
}

async function modelsCases() {
  // As they resolve (docs/plan-view-data.md): its own, else the plan's, its agent's or its
  // peer's, each of those a default.
  const resolved = (name, from) => ({ name, from, default: from !== "step" });
  const tasks = [
    task(11, "own-status", "running", {
      progress: { phase: "running", text: "editing ui/app.css" },
      card: { peer: "w1", started_ms: ago(3), model: resolved("claude-opus-5.5", "step"), effort: resolved("high", "peer") },
    }),
    task(12, "plan-defaults", "done", {
      finished_ms: ago(2), model: "gpt-5.1 (medium reasoning)",
      card: { peer: "w1", started_ms: ago(9), model: resolved("gpt-5.1", "plan"), effort: resolved("medium", "plan") },
    }),
    task(13, "agents-model", "waiting", { card: { model: resolved("gpt-5.1-mini", "agent") } }),
    task(14, "own-effort", "waiting", { card: { model: resolved("claude-sonnet-5.5", "peer"), effort: resolved("low", "step") } }),
    // Kept from before cards were: the model its peer said did the work.
    task(15, "peer-said", "done", { finished_ms: ago(30), model: "gpt-5.1 (high reasoning)" }),
    // A squad step before a member has it: its effort is the plan's, its model not known yet.
    task(16, "squad-review", "waiting", { squad: "qa", target: "qa", card: { effort: resolved("low", "plan") } }),
    task(17, "sign-off", "waiting", { approval: true, target: "carol" }),
    task(18, "ship-it", "waiting", { pull_request: true }),
  ];
  const page = await tableOf(G.fromTasks(tasks), { label: "Plan 1399", onActivate: () => {}, actionLabel: "Show its task" });
  const said = Object.fromEntries(tasks.map((t) => [t.step, page.cell(t.step, "Model").textContent]));
  assert.deepEqual(said, {
    "own-status": "claude-opus-5.5 · high (default)",
    "plan-defaults": "gpt-5.1 (default) · medium (default)",
    "agents-model": "gpt-5.1-mini (default)",
    "own-effort": "claude-sonnet-5.5 (default) · low",
    "peer-said": "gpt-5.1 (high reasoning)",
    "squad-review": "effort low (default)",
    "sign-off": "—",
    "ship-it": "—",
  });
  // The model and the effort each whole on one line, the cell wrapping between them at most.
  const parts = texts(page.cell("own-status", "Model"));
  assert.deepEqual(parts.map((p) => p.text), ["claude-opus-5.5", " · ", "high (default)"]);
  for (const p of [parts[0], parts[2]]) assert.equal(cssOf(p.in, "white-space"), "nowrap", `${p.text} wraps`);
  page.box.remove();

  // The plan editor's table: the model and effort the plan's text gives each step, its own or
  // the plan's.
  const text = [
    "model: gpt-5.1",
    "effort: high",
    "impl @w:app model=claude-sonnet-5.5 Build it",
    "docs after impl @w:app Write the docs",
    "ok after docs approve @me Sign it off",
  ].join("\n");
  const editor = await tableOf(G.fromText(text), { label: "Plan" });
  assert.deepEqual(["impl", "docs", "ok"].map((id) => editor.cell(id, "Model").textContent), [
    "claude-sonnet-5.5 · high (default)", "gpt-5.1 (default) · high (default)", "—",
  ]);
  editor.box.remove();
  // A saved run's: the model each ran with.
  const run = await tableOf(G.fromSteps([{ id: "impl", kind: "model", target: "@w:app", model: "gpt-5.1", status: "done" }]), { label: "Run" });
  assert.equal(run.cell("impl", "Model").textContent, "gpt-5.1");
  run.box.remove();
}

async function wordsCases() {
  // A status and a problem wrap between their words only, each word whole on one line: a
  // step's or a peer's name in them never wraps at its hyphen (#1395). A run of over 48
  // characters without a space may still break, anywhere.
  const hash = "0123456789abcdef".repeat(4);
  const tasks = [
    task(21, "draft-login-form", "done", { finished_ms: ago(9), card: { peer: "builder-one", started_ms: ago(12) } }),
    task(22, "wire-passkey-sign-in", "running", {
      after: ["draft-login-form"], target: "builder-two",
      progress: { phase: "running", text: "editing ui/plan-graph.js" },
      card: { peer: "builder-two", started_ms: ago(5), attempt: 1, attempts: 3 },
    }),
  ];
  const problems = [{ step: "wire-passkey-sign-in", error: true, message: `its branch draft-login-form is at ${hash}` }];
  const page = await tableOf(G.fromTasks(tasks), { label: "Plan 1395", problems, onActivate: () => {}, actionLabel: "Show its task" });
  const status = page.cell("wire-passkey-sign-in", "Status");
  const problem = page.cell("wire-passkey-sign-in", "Problems");
  const done = page.cell("draft-login-form", "Status");
  assert.equal(status.textContent, "Running on builder-two for 5 min, attempt 1 of 3: editing ui/plan-graph.js");
  assert.equal(problem.textContent, `Error: its branch draft-login-form is at ${hash}`);
  for (const [cell, at] of [[status, "the status"], [problem, "the problem"], [done, "a done step's status"]]) {
    const pieces = texts(cell);
    assert.equal(pieces.map((p) => p.text).join(""), cell.textContent, at);
    assert.notEqual(cssOf(cell, "white-space"), "nowrap", `${at} wraps between its words`);
    for (const p of pieces) {
      if (/^\s+$/.test(p.text) || p.text === hash) {
        assert.equal(p.in, cell, `${at}: "${p.text}" is where the cell may wrap`);
      } else {
        assert.ok(!/\s/.test(p.text), `${at}: "${p.text}" is one word`);
        assert.equal(cssOf(p.in, "white-space"), "nowrap", `${at}: ${p.text} wraps, at its hyphen or anywhere`);
      }
    }
  }
  const words = (cell) => texts(cell).filter((p) => p.in !== cell).map((p) => p.text);
  assert.ok(words(status).includes("builder-two") && words(status).includes("ui/plan-graph.js"), "names whole in the status");
  assert.ok(words(done).includes("builder-one"), "the peer's name whole in a done step's status");
  assert.ok(words(problem).includes("draft-login-form"), "a step's name whole in the problem");
  assert.equal(cssOf(problem, "overflow-wrap"), "anywhere", "a run longer than a line breaks");
  page.box.remove();
}

async function fitCases() {
  const activated = [];
  const opts = { label: "Plan 1399", now: NOW, onActivate: (n) => activated.push(n.task), actionLabel: "Show its task" };
  const page = await tableOf(G.fromTasks(hyphenated()), opts);
  const { box, tableBox, cell } = page;
  // A box of its own that scrolls both ways, a region named by the table's caption that Tab
  // stops on, so the keys scroll it too.
  const caption = tableBox.querySelector("caption");
  assert.deepEqual([tableBox.getAttribute("role"), tableBox.getAttribute("tabindex"), caption.textContent], ["region", "0", "Plan 1399"]);
  assert.equal(tableBox.getAttribute("aria-labelledby"), caption.getAttribute("id"));
  assert.equal(cssOf(tableBox, "overflow"), "auto");
  assert.ok(cssOf(tableBox, "max-height"), "it scrolls down too, in its box");
  // Every cell stays a table cell: a row is as tall as what its cells hold, and nothing spills
  // past it. No step sets a model, so there is no Model column (#1539).
  assert.deepEqual(page.heads(), ["Step", "Kind", "Runs on", "Depends on", "Checks", "Status", "Links"]);
  const cells = tableBox.querySelectorAll("th").concat(tableBox.querySelectorAll("td"));
  assert.equal(cells.length, 6 * 7, "a header row and 5 steps, each with 7 columns");
  for (const c of cells) assert.equal(cssOf(c, "display"), null, `"${c.textContent}" stays a table cell`);
  // The header row and the Step column are kept in view as it scrolls, opaque so what scrolls
  // under them doesn't show through.
  const heads = tableBox.querySelectorAll("thead th");
  for (const h of heads) assert.deepEqual([cssOf(h, "position"), cssOf(h, "top")], ["sticky", "0"], `${h.textContent} stays in view`);
  const stepColumn = [heads[0], ...tableBox.querySelectorAll("tbody tr").map((r) => r.children[0])];
  for (const c of stepColumn) {
    assert.deepEqual([c.localName, cssOf(c, "position"), cssOf(c, "left")], ["th", "sticky", "0"], `${c.textContent} stays in view`);
  }
  for (const c of cells) assert.equal(cssOf(c, "background"), "var(--surface)", `"${c.textContent}" is opaque`);

  // A status shows in full, with room for a line of words, wrapping between them.
  const status = cell("own-status", "Status");
  assert.equal(status.textContent, "Running on w2 for 14 min, attempt 2 of 3: editing ui/plan-graph.js");
  assert.equal(cell("ship-it", "Status").textContent, "Waiting to merge for 1 min: ready to merge");
  assert.notEqual(cssOf(status, "white-space"), "nowrap");
  assert.match(cssOf(status, "min-width") ?? "", /^(1[2-9]|[2-9]\d)em$/, "room for a line of words");
  for (const prop of ["text-overflow", "-webkit-line-clamp", "max-height"]) assert.equal(cssOf(status, prop), null, `never cut (${prop})`);

  // Its links: an icon button that shows its task, named for that (its tooltip too), at least
  // 24 px square; and its issue and pull request by number, each opening a new tab, named with
  // how it stands.
  const links = cell("own-status", "Links");
  const go = links.querySelector("button");
  assert.deepEqual([go.textContent, go.getAttribute("aria-label"), go.getAttribute("title")],
    ["", "Show its task: step own-status", "Show its task: step own-status"]);
  assert.equal(go.querySelector("svg").getAttribute("aria-hidden"), "true");
  for (const prop of ["min-width", "min-height"]) assert.ok(Number.parseFloat(cssOf(go, prop)) >= 24, `${prop}: ${cssOf(go, prop)}`);
  await fire(go.querySelector("path"), "click");
  assert.deepEqual(activated, [3]);
  const outs = (id) => cell(id, "Links").querySelectorAll("a");
  // Each named with what it shows first, then whose it is and, for a pull request, how it stands.
  assert.deepEqual([...outs("own-status"), ...outs("ship-it")].map((a) => [a.textContent, a.getAttribute("href"), a.getAttribute("target"),
    a.getAttribute("rel"), a.getAttribute("aria-label")]), [
    ["Issue #1399", "https://github.com/o/r/issues/1399", "_blank", "noopener", "Issue #1399: step own-status's issue (opens a new tab)"],
    ["PR #1528", "https://github.com/o/r/pull/1528", "_blank", "noopener", "PR #1528: step ship-it's pull request, open, CI passing (opens a new tab)"],
  ]);
  // On one line, in the cell, not in place of it.
  const line = links.firstElementChild;
  assert.deepEqual([line.localName, cssOf(line, "display"), cssOf(line, "white-space")], ["div", "flex", "nowrap"]);
  assert.equal(cell("plan-layout", "Links").textContent, "", "a step with no issue nor pull request has its button only");

  // Drawn again as the plan moves on, the control that had the focus has it again: the same
  // link of the same step's row. Where that is gone, the table's box has it.
  outs("ship-it")[0].focus();
  const moved = hyphenated();
  moved[2] = { ...moved[2], status: "done", finished_ms: ago(0), progress: undefined };
  moved[3] = { ...moved[3], status: "running", target: "w3", card: { peer: "w3", started_ms: ago(0) } };
  G.show(box, G.fromTasks(moved), opts);
  assert.ok(!tableBox.hidden, "the table still shows");
  assert.equal(document.activeElement, outs("ship-it")[0]);
  assert.equal(cell("own-status-review", "Status").textContent, "Running on w3 for less than a minute");
  cell("own-status-review", "Links").querySelector("button").focus();
  G.show(box, G.fromTasks(moved.filter((t) => t.step !== "own-status-review")), opts);
  assert.equal(document.activeElement, tableBox);
  box.remove();
}

const sections = { names: namesCases, models: modelsCases, words: wordsCases, fit: fitCases };
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
