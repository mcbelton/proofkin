// The peers pane's full view (#1240), run by tests/ui.rs on ui/app.css. "grid" draws the
// connected peers of four machines with ui/app.js's renderPeers on ui/index.html's own layout
// (tests/fake-page.cjs), maximizes the pane with its button (ui/layout.js) and lays the list
// out by the stylesheet's own rules at a wide page: side by side in full view, one column in
// the sidebar. "width" reads the stylesheet as tests/action_rows.test.cjs does: no 960 px cap
// on the maximized pane's cards, and a history chart's bars as wide as their column.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { Element, Node, document, $, fire, mount } = require("./fake-page.cjs");

const css = fs.readFileSync(process.argv[2], "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const section = process.argv[3];

// Selectors split at their top-level commas (not those inside :is(...)).
const selectorsOf = (text) => {
  const out = [];
  let depth = 0;
  let part = "";
  for (const ch of text) {
    if (ch === "(" || ch === "[") depth += 1;
    else if (ch === ")" || ch === "]") depth -= 1;
    if (ch === "," && depth === 0) {
      out.push(part.trim());
      part = "";
    } else part += ch;
  }
  return [...out, part.trim()].filter(Boolean);
};

// Every rule in order as { at, selector, decls }: `at` is the @media (or other at-rule) it
// sits in, null at the top level.
const rules = [];
const blocks = [];
for (const [, at, sel, body] of css.matchAll(/(@[^{}]*)\{|([^{}]+)\{([^{}]*)\}|\}/g)) {
  if (at !== undefined) {
    blocks.push(at.trim());
  } else if (sel !== undefined) {
    const decls = {};
    for (const part of body.split(";")) {
      const i = part.indexOf(":");
      if (i > 0) decls[part.slice(0, i).trim()] = part.slice(i + 1).trim();
    }
    for (const selector of selectorsOf(sel)) rules.push({ at: blocks.at(-1) ?? null, selector, decls });
  } else {
    blocks.pop();
  }
}

// A page `width` px wide, light theme, no forced colors: only width queries apply.
const applies = (at, width) => {
  if (at === null) return true;
  const query = /^@media\s+(.*)$/.exec(at);
  if (!query || /,|\bnot\b|\bor\b/.test(query[1])) return false;
  return [...query[1].matchAll(/\(([^)]*)\)/g)].every(([, feature]) => {
    const [name, value] = feature.split(":").map((s) => s.trim());
    if (name === "min-width") return width >= parseFloat(value);
    if (name === "max-width") return width <= parseFloat(value);
    return false;
  });
};
// Ids, then classes, attributes and pseudo-classes, then tags.
const specificity = (s) => {
  const bare = s.replace(/"[^"]*"/g, "");
  return [
    (bare.match(/#[\w-]+/g) ?? []).length,
    (bare.match(/\.[\w-]+|\[[^\]]*\]|:[\w-]+/g) ?? []).length,
    (bare.replace(/\[[^\]]*\]/g, "").match(/(?:^|[\s>+~])[a-z][\w-]*/gi) ?? []).length,
  ];
};
const compare = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
// The fake page reads tags, ids, classes, attributes and :not() with descendant combinators;
// a rule it can't read (:hover, ::before, >) doesn't style the plain state measured here.
const matches = (node, selector) => {
  try {
    return node.matches(selector);
  } catch {
    return false;
  }
};
/** The declarations that win for `node` on a page `width` px wide. */
const style = (node, width) => Object.assign({}, ...rules
  .map((rule, order) => ({ ...rule, order }))
  .filter((r) => applies(r.at, width) && matches(node, r.selector))
  .sort((a, b) => compare(specificity(a.selector), specificity(b.selector)) || a.order - b.order)
  .map((r) => r.decls));

const px = (v) => parseFloat(v) || 0;
/** The horizontal padding and border of a box, both sides. */
const chrome = (s) => {
  const p = (s.padding ?? "0").split(/\s+/).map(px);
  const border = s.border && s.border !== "none" ? px(s.border) : 0;
  return 2 * (p[1] ?? p[0]) + 2 * border;
};
const columnGap = (s) => px(s["column-gap"] ?? (s.gap ?? "0").split(/\s+/).at(-1));

/** The widths of the columns a list lays its items in, `width` px wide: one for a block or a
 * flex column, else its grid's tracks (fixed, `Npx`, and flexible, `1fr` or `minmax(0, 1fr)`,
 * or `repeat(auto-fill, minmax(Npx, 1fr))` as the browser repeats it). */
function columns(s, width) {
  if (!s.display || s.display === "block") return [width];
  if (s.display === "flex") {
    assert.equal(s["flex-direction"], "column", "a flex list here is a column");
    return [width];
  }
  assert.equal(s.display, "grid");
  const gap = columnGap(s);
  const template = s["grid-template-columns"];
  const fill = /^repeat\(auto-fill,\s*minmax\((\d+)px,\s*1fr\)\)$/.exec(template);
  if (fill) {
    const count = Math.max(1, Math.floor((width + gap) / (Number(fill[1]) + gap)));
    return new Array(count).fill((width - gap * (count - 1)) / count);
  }
  const tracks = template.split(/\s+(?![^(]*\))/);
  const fixed = tracks.filter((t) => /^\d+px$/.test(t)).reduce((sum, t) => sum + px(t), 0);
  const flexible = tracks.filter((t) => /^(1fr|minmax\(0,\s*1fr\))$/.test(t)).length;
  assert.equal(tracks.length, flexible + tracks.filter((t) => /^\d+px$/.test(t)).length, template);
  const share = (width - fixed - gap * (tracks.length - 1)) / flexible;
  return tracks.map((t) => (/^\d+px$/.test(t) ? px(t) : share));
}

function gridCases() {
  const ui = path.join(__dirname, "..", "ui");
  const app = fs.readFileSync(path.join(ui, "app.js"), "utf8");
  const layoutJs = fs.readFileSync(path.join(ui, "layout.js"), "utf8");
  const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");
  const take = (name) => {
    const found = new RegExp(`^function ${name}\\([\\s\\S]*?\\r?\\n\\}\\r?\\n`, "m").exec(app);
    assert.ok(found, `app.js defines ${name}`);
    return found[0];
  };
  const dollar = /^const \$ = .*$/m.exec(app);
  const start = app.indexOf("const peerUpgradePending =");
  const end = app.indexOf("function resolvedRefusal(", start);
  assert.ok(dollar && start >= 0 && end > start, "app.js draws the connected peers");

  mount(index, "div", 'class="layout"');
  mount(index, "section", 'class="card" aria-labelledby="trust-h"');
  for (const node of [$(".layout"), $("#main")]) node.style = { setProperty() {}, removeProperty() {} };

  // Four machines, two agents on the first; each with its last hour of samples.
  const GIB = 2 ** 30;
  const now = 1_700_000_000_000;
  const machines = ["a1", "b2", "c3", "d4"].map((c) => c.repeat(8));
  const machine = (id) => ({
    id, tasks_running: 1, checks_running: 0, checks_waiting: 0, check_slots: 2,
    resources: { cpu_percent: 40, memory_total: 32 * GIB, memory_available: 16 * GIB },
  });
  const peer = (name, on) => ({
    id: name.padEnd(64, "0"), short: name, name, version: "0.60.0", capabilities: [], machine: machine(on),
  });
  const state = {
    me: { name: "boss" }, trusted: [], tasks: [],
    peers: [peer("w1", machines[0]), peer("w2", machines[0]), peer("w3", machines[1]),
      peer("w4", machines[2]), peer("w5", machines[3])],
    machineHistory: Object.fromEntries(machines.map((id) => [id, [0, 20, 40].map((ago) => ({
      at_ms: now - ago * 60_000, cpu_percent: 40, memory_total: 32 * GIB, memory_available: 16 * GIB,
      disks: [{ free: 100 * GIB, total: 500 * GIB }],
    }))])),
    machineHistoryNow: now,
  };
  const sandbox = {
    document, Node, state, JSON, Number, Math, Array, Set, Object, String,
    avatar: () => null,
    loadBadge: () => null,
    machineLine: () => null,
    providerLabel: (c) => c,
    peerReportsPause: () => false,
    deferWhileMenuOpen: () => false,
    hideResolvedRefusals() {},
    renderTaskOptions() {},
    syncEditorModels() {},
    toast() {},
  };
  vm.createContext(sandbox);
  vm.runInContext(
    `"use strict";\n${dollar[0]}\n${take("el")}\n${take("icon")}\n${take("machineGib")}\n${app.slice(start, end)}`,
    sandbox, { filename: "app.js" },
  );
  vm.runInContext(layoutJs, sandbox, { filename: "layout.js" });
  sandbox.initLayout(null);
  vm.runInContext("renderPeers()", sandbox);

  // Each machine is one item of the list: its row, then its agents under it.
  const list = $("#peer-list");
  const items = list.children;
  assert.deepEqual(items.map((li) => li.className), new Array(4).fill("machine-column"));
  assert.deepEqual(items.map((li) => {
    const [group, ...peers] = li.querySelector("ul.machine-peers").children;
    assert.equal(group.className, "machine-group");
    assert.ok(group.querySelector(".machine-charts"), "its last hour as charts");
    return [group.querySelector(".machine-name").textContent, peers.map((p) => p.querySelector(".name").textContent)];
  }), [
    ["Machine a1a1a1a1", ["w1", "w2"]], ["Machine b2b2b2b2", ["w3"]],
    ["Machine c3c3c3c3", ["w4"]], ["Machine d4d4d4d4", ["w5"]],
  ]);

  // The list's width on a page `page` px wide: the page less the layout's padding and the
  // card's (full view), or the sidebar's default width less the card's (the sidebar).
  const card = list.closest("section.card");
  const listWidth = (page, full) => (full
    ? page - chrome(style($(".layout"), page))
    : Math.min(Math.max(300, 0.22 * page), 360)) - chrome(style(card, page));
  /** Where each machine is: [row, column], on a page `page` px wide. */
  const placed = (page, full) => {
    const tracks = columns(style(list, page), listWidth(page, full));
    for (const li of items) {
      assert.deepEqual(columns(style(li.querySelector("ul.machine-peers"), page), 400), [400],
        "a machine's agents stand in one column under it");
    }
    return { tracks, at: items.map((_, i) => [Math.floor(i / tracks.length), i % tracks.length]) };
  };

  // The sidebar: one column, the machines one under another.
  const sidebar = placed(1600, false);
  assert.equal(sidebar.tracks.length, 1);
  assert.deepEqual(sidebar.at, [[0, 0], [1, 0], [2, 0], [3, 0]]);

  // Maximized on a wide page: three machines side by side, the fourth starts the next row.
  return fire($("#peers-pane-max"), "click").then(() => {
    assert.equal($(".layout").getAttribute("data-maximized"), "left");
    const full = placed(1600, true);
    assert.equal(full.tracks.length, 3, `${full.tracks.length} columns`);
    assert.ok(full.tracks.every((w) => w >= 440), `columns ${full.tracks}`);
    assert.deepEqual(full.at, [[0, 0], [0, 1], [0, 2], [1, 0]]);
    // A narrower window still shows two side by side; back to the sidebar, one column again.
    assert.equal(placed(1000, true).tracks.length, 2);
    return fire($("#peers-pane-max"), "click");
  }).then(() => {
    assert.equal($(".layout").hasAttribute("data-maximized"), false);
    assert.equal(placed(1600, false).tracks.length, 1);
    return "in full view the machines stand side by side, each a column with its agents; in the sidebar one column";
  });
}

/** A small page: the peers pane, maximized or not, with one machine and its CPU chart. */
function chartPage(maximized) {
  const node = (tag, attrs, ...children) => {
    const n = new Element(tag);
    for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
    n.append(...children);
    return n;
  };
  const bars = node("span", { class: "chart-bars" },
    ...Array.from({ length: 30 }, () => node("span", { class: "chart-bar h4" })));
  const label = node("span", { class: "chart-label" }, "CPU");
  const said = node("span", { class: "chart-said" }, "5%–100%, now 35%");
  const chart = node("span", { class: "machine-chart", role: "img" }, label, bars, said);
  const group = node("li", { class: "machine-group" }, node("div", { class: "machine-charts" }, chart));
  const column = node("li", { class: "machine-column" }, node("ul", { class: "list machine-peers" }, group));
  const card = node("section", { class: "card" }, node("ul", { class: "list", id: "peer-list" }, column));
  const layout = node("div", { class: "layout", "data-left": "open" },
    node("div", { class: "layout-top" }, node("aside", { class: "sidebar pane", id: "peers-pane" }, card)));
  if (maximized) layout.setAttribute("data-maximized", "left");
  return { card, column, group, chart, label, bars, said };
}

/** The width of a chart's bars, all 30 and the gaps between them, in a machine's column
 * `width` px wide on a page `page` px wide. */
function barsWidth(page, maximized, width) {
  const p = chartPage(maximized);
  const inner = width - chrome(style(p.column, page)) - chrome(style(p.group, page));
  const chart = style(p.chart, page);
  const bars = style(p.bars, page);
  const bar = style(p.bars.children[0], page);
  const gap = px(bars.gap);
  let cell;
  if (chart.display === "grid") {
    // The label takes the first track; the bars, placed next, stretch over the second.
    const tracks = columns(chart, inner);
    assert.equal(style(p.label, page)["grid-column"], undefined);
    assert.equal(bars["grid-column"], undefined);
    assert.equal(bars.width, undefined, "the bars have no width of their own");
    assert.ok(!bars["justify-self"] || bars["justify-self"] === "stretch");
    assert.equal(style(p.said, page)["grid-column"], "2", "the range in words goes under the bars");
    cell = tracks[1];
  } else {
    // A flex row: the bars keep their content's width.
    assert.equal(bars.flex, "none");
    cell = 30 * px(bar.width) + 29 * gap;
  }
  const grow = bar.flex ? parseFloat(bar.flex.split(/\s+/)[0]) : 0;
  const each = grow > 0 ? (cell - 29 * gap) / 30 : px(bar.width);
  return { total: 30 * each + 29 * gap, each };
}

function widthCases() {
  // No width cap on the maximized peers pane's cards, at any wide page.
  for (const page of [1000, 1600, 2560]) {
    const { card } = chartPage(true);
    const cap = style(card, page)["max-width"];
    assert.ok(cap === undefined || cap === "none", `the maximized pane's card is capped at ${cap}`);
  }
  assert.ok(!rules.some((r) => /data-maximized/.test(r.selector) && /960px/.test(r.decls["max-width"] ?? "")),
    "no 960px cap in full view");

  // Full view: the bars fill what their column leaves beside the label, and grow with it.
  const columnChrome = (page) => {
    const p = chartPage(true);
    return chrome(style(p.column, page)) + chrome(style(p.group, page));
  };
  for (const width of [440, 520, 900]) {
    const { total, each } = barsWidth(1600, true, width);
    const label = px(style(chartPage(true).label, 1600).width);
    const gap = columnGap(style(chartPage(true).chart, 1600));
    assert.equal(Math.round(total), Math.round(width - columnChrome(1600) - label - gap), `in a ${width} px column`);
    assert.ok(each > 4, `${each} px bars`);
  }
  assert.ok(barsWidth(1600, true, 900).total > barsWidth(1600, true, 440).total, "wider column, wider chart");

  // The sidebar keeps today's chart: 30 bars of 4 px, whatever the pane's width.
  for (const width of [300, 360, 640]) assert.equal(barsWidth(1600, false, width).total, 149);
  return "the maximized peers pane has no 960 px cap and its charts are as wide as their column";
}

const cases = { grid: gridCases, width: widthCases };
assert.ok(cases[section], `run with one of: ${Object.keys(cases).join(", ")}`);
Promise.resolve().then(() => cases[section]()).then((what) => console.log(`ok: ${what}`), (e) => {
  console.error(e);
  process.exit(1);
});
