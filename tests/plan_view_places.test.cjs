// Cases for the places that draw the plan view (ui/plan-graph.js, #1399), run by tests/ui.rs one
// section at a time in node: each place's own code (app.js's parts, loaded through
// tests/app-loader.cjs, and ui/plan-builder.js) with the plan view's scripts, on the small fake
// page of tests/fake-page.cjs, in the parts of ui/index.html they draw in. Each prints
// "ok: <section>".
// - `editor`: the plan editor's Graph tab draws the plan view from the plan's text, again as the
//   text changes, with no status; its keys work as before; choosing it gives the editor's page
//   the view's own address (#plan/edit/graph) in the browser's history;
// - `dialog`: a plan card's View graph opens the running plan's view, with its summary strip
//   and its Graph, Timeline and Table tabs, in a dialog that uses the window (up to about
//   1400 px wide and as tall as a dialog may be, the box of the view shown filling it and
//   scrolling in itself); its keys work as before, and another plan in its place starts with
//   its parts as the layout opens them;
// - `live`: View graph is drawn again as the run changes, its cards, strip, Timeline and table
//   alike, keeping the view chosen, the parts opened and the focus;
// - `playbook`: a playbook's View graph draws the plan view of its plan, with no status;
// - `run`: an evidence run's report draws the plan view of its steps, with how each ended;
// - `room`: plan 698's shape in a 1024 × 768 window, as View graph opens it (its first step
//   focused, that step's implied arrows listed under the drawing, in the canvas): the graph's
//   viewport takes at least 55% of the dialog's height, and so do the Timeline and the table,
//   under a compact strip and the tools, and no paragraph that explains the view shows until
//   How to read this is opened. The fake page lays nothing out, so the case measures heights as
//   ui/app.css lays the dialog out (see "heights" below): each box from its rules, text at a
//   fixed width per character;
// - `help`: How to read this opens and closes what explains the view, which still describes
//   its drawing to screen readers (aria-describedby), open or closed;
// - `table`: plan 698's table (19 steps in three parts, 13 running after the step whose work
//   they apply, none setting a model) in a 1024 × 768 window: one Depends on column for what a
//   step runs after and applies, no Model column until a step sets a model, and no wider than
//   its box, so it doesn't scroll sideways. The fake page lays nothing out, so the case measures
//   the table's least width as a browser lays a table out (see "a table's width" below): each
//   column as wide as its widest cell's longest run of text that can't wrap;
// - `fit`: a one-row plan's graph in the dialog (#1395): its canvas as tall as its drawing, which
//   is as tall as its row, though the dialog has more room, at 1024 × 768, in a window too short
//   for it, and at 1440 × 900; and laid out for the dialog's own width from its first drawing,
//   never for the width it takes while the dialog is closed (#1676);
// - `fanin`: a plan whose steps run in parallel, joined by a fan-in (`apply=a,b`, #2309), in the
//   plan editor's Graph tab, a running plan's View graph and an evidence run's report: the steps
//   it joins stacked in one layer, each card saying which run in parallel with it, the fan-in's
//   card naming each step it applies, a solid arrow from each, in the table, the legend and how
//   to read the view; joined to one step again in the Builder, it looks as a plan without a
//   fan-in does;
// - `undo`: the Builder removes a step or a claim at once, with no question, and offers its
//   Undo under the list it left (#2672): Undo puts the plan's text back and the focus on the
//   card, refuses once the plan changed since, and goes when another plan is drawn.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement } = require("./app-loader.cjs");
const { Element, Node, Text, document, $, fire, mount } = require("./fake-page.cjs");

const root = path.join(__dirname, "..");
const ui = path.join(root, "ui");
const index = fs.readFileSync(path.join(ui, "index.html"), "utf8");

// ---------- the page ----------

/// What the agent answers the page's requests with: the cases set it.
let answer = (url) => assert.fail(`no request was expected: ${url}`);
/// The steps Enter on View graph showed in Tasks, by their tasks.
const shownSteps = [];
/// An event as the page's code makes one (the plan editor's text says it changed).
class Event {
  constructor(type, init = {}) {
    this.type = type;
    this.bubbles = Boolean(init.bubbles);
    this.defaultPrevented = false;
  }
  preventDefault() {
    this.defaultPrevented = true;
  }
  stopPropagation() {
    this.stopped = true;
  }
}
const stored = new Map();
const sandbox = Object.assign(loadApp({}, statement("let graphShown"), statement("let playbooks"), statement("const playbookPicker"),
  statement("const undoOffers =")), {
  document, Node, Event, HTMLElement: Element, CSS: { escape: (s) => s }, setTimeout, clearTimeout, console,
  crypto: require("node:crypto").webcrypto,
  localStorage: { getItem: (key) => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, String(value)) },
  api: async (url, options = {}) => answer(url, options),
  toast: () => {},
  state: { tasks: [], runs: [], peers: [], runLinks: [], autoResumes: [], squads: [] },
  autoResumeEnabled: true,
  // A plan's card in Tasks, the parts these cases don't look at stubbed (as in tests/plan_family.test.cjs).
  openPlans: new Map(), openResults: new Map(), pauseRequests: new Map(),
  stamp: (ms) => `T${ms}`, duration: () => "1s", providerLabel: () => "Copilot",
  promptNode: () => null, reviewText: () => "", taskStatusText: (t) => t.status, waitingTitle: () => "",
  statusNode: (status, label) => sandbox.el("span", { class: `status ${status}` }, label),
  icon: () => null, ICONS: {}, cancelTask: () => {}, stepMovable: () => false,
  stepRetryRequests: new Set(), stepRetryErrors: new Map(),
  renderSquads: () => {}, loadBadge: () => null, renderMergeCard() {},
  // Where Enter on a step of View graph goes: its task, in Tasks.
  showStep: (id) => shownSteps.push(id),
  // An evidence run's report, around its graph.
  hideTopicDelete() {}, renderMarkdown: (text) => document.createTextNode(text), inlineMd: (text) => text,
});
const scripts = ["plan-text.js", "plan-layout.js", "plan-summary.js", "plan-timeline.js", "plan-graph.js", "plan-designer.js",
  "models.js", "resume.js", "plan-family.js", "task-clear.js"];
for (const file of scripts) vm.runInContext(fs.readFileSync(path.join(ui, file), "utf8"), sandbox, { filename: file });
mount(index, "section", 'aria-labelledby="tasks-h"');
for (const id of ["graph-dialog", "playbook-dialog", "run-dialog"]) mount(index, "dialog", `id="${id}"`);
// The plan editor's page, in place of the main page while it shows.
mount(index, "section", 'class="plan-editor-page" id="plan-editor-page"');
/// How wide the graph dialog's graph is in a window wider than the dialog: 1400 px less its
/// body's padding and its border.
const DIALOG_WIDTH = 1400 - 2 * 20 - 2;
$("#graph-dialog-graph").clientWidth = DIALOG_WIDTH;
// The plan editor's script wires up its views as it loads.
vm.runInContext(fs.readFileSync(path.join(ui, "plan-builder.js"), "utf8"), sandbox, { filename: "plan-builder.js" });
// The dialogs, wired up as app.js's init does it: Close, focus back where it was, Escape.
for (const wiring of ['$("#graph-close").addEventListener("click"', '$("#graph-dialog").addEventListener("close"', '$("#run-close").addEventListener("click"']) {
  const line = app.split(/\r?\n/).find((l) => l.includes(wiring));
  assert.ok(line, `app.js has ${wiring}`);
  vm.runInContext(line, sandbox);
}
for (const id of ["graph-dialog", "playbook-dialog", "run-dialog"]) {
  assert.match(app, new RegExp(`"#${id}"[^\\]]*\\]\\) guardDialog\\(\\$\\(id\\)\\)`), `app.js guards #${id}`);
  sandbox.guardDialog($(`#${id}`));
}

/// The step whose card has the focus, if one has.
const focusedStep = () => document.activeElement.getAttribute?.("data-step") ?? null;
/// Presses `key` where the focus is.
const press = (key) => fire(document.activeElement, "keydown", { key });
/// Lets what the page started (a request, and what follows it) end.
async function settle() {
  for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
}

/// The plan view drawn in `box`, failing unless it is the plan view (#1399): drawn at 100% (its
/// drawing as large as its layout, never shrunk), no text under 12 px and no word over an
/// arrow. Its cards by step, in tab order, each with its status (null without), what its lines
/// say by their role, whether it has a status icon, its role and its accessible name; its part
/// headers ([part, expanded]); its arrows drawn ("from->to apply" for a solid one, "after" for a
/// dotted one); the views it offers; its summary strip's segments by their names (null without
/// a strip); what its legend says; and the drawing's name.
function viewOf(box) {
  const pg = box.querySelector(".pg");
  assert.ok(pg, "the plan view is drawn");
  const svg = pg.querySelector(".pg-canvas .pg-svg");
  assert.deepEqual([svg.getAttribute("width"), svg.getAttribute("height")], svg.getAttribute("viewBox").split(" ").slice(2),
    "at 100%, never shrunk");
  const texts = svg.querySelectorAll("text");
  assert.ok(texts.length && texts.every((t) => Number(t.getAttribute("font-size")) >= 12), "no text under 12 px");
  assert.equal(svg.querySelectorAll(".pg-edges text").length, 0, "no word over an arrow");
  const said = (g) => {
    const lines = {};
    for (const t of g.querySelectorAll("text")) {
      const role = t.getAttribute("data-role");
      lines[role] = lines[role] ? `${lines[role]} ${t.textContent}` : t.textContent;
    }
    return lines;
  };
  const summary = pg.querySelector(".pg-summary");
  return {
    cards: new Map(svg.querySelectorAll(".pg-node").map((g) => [g.getAttribute("data-step"), {
      el: g, status: g.getAttribute("data-status"), lines: said(g), icon: Boolean(g.querySelector(".pg-icon")),
      role: g.getAttribute("role"), name: g.getAttribute("aria-label"),
    }])),
    parts: svg.querySelectorAll(".pg-part-toggle").map((t) => [t.getAttribute("data-part"), t.getAttribute("aria-expanded")]),
    arrows: svg.querySelectorAll(".pg-edges .pg-edge").map((e) => `${e.getAttribute("data-from")}->${e.getAttribute("data-to")} ${
      e.getAttribute("class").split(" ").find((c) => c !== "pg-edge").slice("pg-edge-".length)}`),
    views: pg.querySelectorAll('.pg-tools [role="radio"]').map((r) => r.textContent),
    strip: summary.hidden ? null : summary.querySelectorAll(".psum-seg").map((b) => b.getAttribute("aria-label")),
    legend: pg.querySelectorAll(".pg-legend li").map((li) => li.textContent),
    label: svg.getAttribute("aria-label"),
  };
}

/// The header of part `key` in `box`'s drawing, a button that folds and opens it.
const toggleIn = (box, key) => box.querySelectorAll(".pg-part-toggle").find((t) => t.getAttribute("data-part") === key);
/// The view switch's choice `name` in `box`.
const viewChoice = (box, name) => box.querySelectorAll('.pg-tools [role="radio"]').find((r) => r.textContent === name);

// ---------- ui/app.css, as the browser applies it ----------

/// ui/app.css's rules outside its @media blocks (which apply only sometimes), in order: each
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

/// How specific selector `sel` is: its ids, then its classes, attributes and states, then tags.
function specificity(sel) {
  const bare = sel.replace(/\[[^\]]*\]/g, "[]");
  const ids = (bare.match(/#[\w-]+/g) ?? []).length;
  const classes = (bare.match(/\.[\w-]+|\[\]|:(?!not\()[\w-]+/g) ?? []).length;
  const tags = (bare.match(/(?:^|[\s>+~(])[a-z][\w-]*/gi) ?? []).length;
  return ids * 10000 + classes * 100 + tags;
}

/// RULES' declarations by property: each selector setting it, ranked ([specificity, order]),
/// with the tag, id and classes its last compound needs, which rule out most elements at once.
const BY_PROP = (() => {
  const index = new Map();
  RULES.forEach((rule, order) => {
    for (const sel of rule.selectors) {
      const last = sel.replace(/:not\([^)]*\)|\[[^\]]*\]/g, "").split(/[\s>+~]+/).filter(Boolean).at(-1) ?? "";
      const need = {
        tag: /^[a-z][\w-]*/i.exec(last)?.[0].toLowerCase() ?? null,
        id: /#([\w-]+)/.exec(last)?.[1] ?? null,
        classes: [...last.matchAll(/\.([\w-]+)/g)].map((m) => m[1]),
      };
      for (const [prop, value] of rule.declarations) {
        if (!index.has(prop)) index.set(prop, []);
        index.get(prop).push({ sel, rank: [specificity(sel), order], value, ...need });
      }
    }
  });
  return index;
})();
/// What ruleOf found, by property and by what a selector's match depends on (signature).
const found = new Map();
/// What a selector's match on `el` depends on: the tag, attributes and checked state of it and
/// of each element it is in.
function signature(el) {
  const parts = [];
  for (let n = el; n instanceof Element; n = n.parentNode) parts.push(`${n.localName}${n.checked ? ":checked" : ""}[${[...n.attrs].join("|")}]`);
  return parts.join(" < ");
}

/// The rule of ui/app.css that gives property `prop` (one that isn't inherited) its value on
/// `el`: the most specific rule matching it, the last of equal ones, as { value, rank }; null
/// where none sets it. The fake page reads no states (:hover) nor child or sibling combinators:
/// a rule with one doesn't apply here.
function ruleOf(el, prop) {
  const key = `${prop} ${signature(el)}`;
  if (found.has(key)) return found.get(key);
  const classes = new Set(el.className.split(/\s+/));
  let best = null;
  for (const r of BY_PROP.get(prop) ?? []) {
    if ((r.tag && r.tag !== el.localName) || (r.id && r.id !== el.id) || r.classes.some((c) => !classes.has(c))) continue;
    let hit = false;
    try {
      hit = el.matches(r.sel);
    } catch {
      hit = false;
    }
    if (hit && (!best || wins(r.rank, best.rank))) best = { rank: r.rank, value: r.value };
  }
  found.set(key, best);
  return best;
}

/// Whether a declaration ranked `a` ([specificity, order]) wins over one ranked `b`: it is more
/// specific, or as specific and later.
const wins = (a, b) => a[0] > b[0] || (a[0] === b[0] && a[1] >= b[1]);

/// The value ui/app.css gives property `prop` (one that isn't inherited) on `el`, as ruleOf
/// finds it, or its own style's (set by the page's script, as the plan graph sizes its drawing)
/// over it; null where none sets it.
const cssOf = (el, prop) => el.style?.[prop.replace(/-([a-z])/g, (_, c) => c.toUpperCase())] || (ruleOf(el, prop)?.value ?? null);

/// `value` with each var(--name, fallback) in it as `el`'s custom property --name, its own style's
/// or that of a box it is in (the page's script sets them), else the fallback.
const withVars = (el, value) => (value == null ? value
  : value.replace(/var\((--[\w-]+)(?:,\s*([^()]*))?\)/g, (_, name, fallback) => inherited(el, (n) => n.style?.[name] || null) ?? fallback ?? ""));

// ---------- heights, as ui/app.css lays the dialog out ----------

// The fake page lays nothing out, so the cases measure the dialog as ui/app.css lays it out, in
// a window wider than 900 px (where none of its @media blocks touches the dialog), the dialog
// no larger than a browser keeps a modal one (dialogSize), all boxes sized border to border (its
// `*` rule): each box's padding, border, margins, height and min-height from its rules (a % of
// the box it is in, vh and vw of the window), with the browser's own margins (a paragraph's and
// a list's 1em above and under); flex columns, and blocks, one under another with their gap,
// where the item that grows (flex: 1) takes the room the others leave; flex rows and grids side
// by side, onto lines where they wrap; and text at the fixed width per character the plan graph
// measures with here (planGraph.measure), on lines of its font size times its line height (the
// page's 1.5). That width (0.6 of the font size) is wider than most fonts set text, so the model
// errs toward less room for the view.

const G = vm.runInContext("planGraph", sandbox);
const sum = (list) => list.reduce((a, b) => a + b, 0);
/// The page's font: its size and its line height (body's font: 14px/1.5).
const PAGE_FONT = (() => {
  const font = RULES.find((r) => r.selectors.includes("body") && r.declarations.has("font")).declarations.get("font");
  const [, size, line] = /([\d.]+)px\/([\d.]+)/.exec(font);
  return { size: Number(size), line: Number(line) };
})();

/// `text` cut at each `sep` that isn't in parentheses, each part trimmed.
function cut(text, sep) {
  const parts = [""];
  let depth = 0;
  for (const ch of text) {
    depth += ch === "(" ? 1 : ch === ")" ? -1 : 0;
    if (ch === sep && !depth) parts.push("");
    else parts[parts.length - 1] += ch;
  }
  return parts.map((p) => p.trim()).filter(Boolean);
}

/// CSS length `value` in CSS pixels: px, em (of `em`), % (of `of`), vh and vw (of the window
/// `win`: { vw, vh }), and calc(), min(), max() and clamp() of them; null for auto, none and
/// what it can't work out (a % of nothing known).
function length(value, { win = null, em = PAGE_FONT.size, of = null } = {}) {
  const v = String(value ?? "").replace(/!important$/, "").trim();
  const call = /^(calc|min|max|clamp)\((.*)\)$/s.exec(v);
  if (call) {
    const parts = cut(call[2], call[1] === "calc" ? " " : ",");
    const each = (p) => length(p, { win, em, of });
    if (call[1] === "calc") {
      let total = each(parts[0]);
      for (let i = 1; i < parts.length && total != null; i += 2) {
        const term = each(parts[i + 1]);
        total = term == null ? null : total + (parts[i] === "-" ? -term : term);
      }
      return total;
    }
    const args = parts.map(each);
    if (args.some((a) => a == null)) return null;
    if (call[1] === "clamp") return Math.min(Math.max(args[0], args[1]), args[2]);
    return call[1] === "min" ? Math.min(...args) : Math.max(...args);
  }
  const m = /^(-?[\d.]+)(px|em|%|vh|vw)?$/.exec(v);
  if (!m) return null;
  const n = Number(m[1]);
  if (m[2] === "em") return n * em;
  if (m[2] === "%") return of == null ? null : (n * of) / 100;
  if (m[2] === "vh" || m[2] === "vw") return win ? (n * win[m[2]]) / 100 : null;
  return n;
}

/// What `get(n)` gives for the nearest of `el` and the elements it is in that it gives
/// something for (an inherited property's value).
function inherited(el, get) {
  for (let n = el; n instanceof Element; n = n.parentNode) {
    const v = get(n);
    if (v != null) return v;
  }
  return null;
}

/// `el`'s font size in CSS pixels: its own, else that of what it is in (from a font-size, or a
/// font that says one).
const fontSize = (el) => inherited(el, (n) => length(cssOf(n, "font-size")) ?? length(/[\d.]+px/.exec(cssOf(n, "font") ?? "")?.[0]))
  ?? PAGE_FONT.size;
/// The height of a line of `el`'s text: its line height, a number of times its font size or a
/// length, its own or that of what it is in (the page's 1.5 times its font size).
function lineHeight(el) {
  const v = inherited(el, (n) => cssOf(n, "line-height") ?? /px\/([\d.]+)/.exec(cssOf(n, "font") ?? "")?.[1] ?? null);
  return /^[\d.]+$/.test(v ?? "") ? Number(v) * fontSize(el) : length(v) ?? PAGE_FONT.line * fontSize(el);
}
const mono = (el) => (inherited(el, (n) => cssOf(n, "font-family")) ?? "").includes("--mono");
const nowrap = (el) => inherited(el, (n) => cssOf(n, "white-space")) === "nowrap";
/// How wide text node `t` is on one line, in its font, as the plan graph measures it here.
const textWidth = (t) => G.measure(t.data.replace(/\s+/g, " "), { size: fontSize(t.parentNode), weight: 400, mono: mono(t.parentNode) });

const BLOCK_TAGS = new Set(["div", "p", "ul", "ol", "section", "h1", "h2", "h3", "h4", "dialog", "form", "table", "aside"]);
/// How `el` is displayed: as its rules say, else as its tag is (a block, a list item, inline).
const displayOf = (el) => (cssOf(el, "display") ?? (BLOCK_TAGS.has(el.localName) ? "block" : el.localName === "li" ? "list-item" : "inline"))
  .replace(/\s*!important$/, "");
/// What `el` lays out in its flow: its elements that show (neither hidden, nor not displayed,
/// nor placed out of the flow), and its text with words in it.
const itemsOf = (el) => el.childNodes.filter((n) => (n instanceof Text ? /\S/.test(n.data)
  : !n.hidden && displayOf(n) !== "none" && !/^(absolute|fixed)/.test(cssOf(n, "position") ?? "")));

/// A shorthand's values for the four sides (top, right, bottom, left), as CSS spreads one, two,
/// three or four of them.
function spread(value) {
  const [a, b = a, c = a, d = b] = value.trim().split(/\s+/);
  return [a, b, c, d];
}

/// `el`'s padding or margin (`prop`) on its four sides (top, right, bottom, left) in CSS
/// pixels: its shorthand's, each side's own over it where a rule as specific or later says
/// one; else the browser's own (a paragraph's and a list's margin of 1em above and under, a
/// list's padding of 40px on its left). auto is 0.
function sides(el, prop) {
  const em = fontSize(el);
  const list = ["ul", "ol"].includes(el.localName);
  const browser = prop === "margin" ? (list || el.localName === "p" ? [em, 0, em, 0] : [0, 0, 0, 0]) : [0, 0, 0, list ? 40 : 0];
  const all = ruleOf(el, prop);
  const out = all ? spread(all.value).map((v) => length(v, { em }) ?? 0) : browser;
  ["top", "right", "bottom", "left"].forEach((side, i) => {
    const one = ruleOf(el, `${prop}-${side}`);
    if (one && (!all || wins(one.rank, all.rank))) out[i] = length(one.value, { em }) ?? 0;
  });
  return out;
}

/// The width of `el`'s border on its four sides (top, right, bottom, left), from its border or
/// each side's own.
function borders(el) {
  const width = (v) => (/^(none|0)\b/.test(v.trim()) ? 0 : length(/-?[\d.]+px/.exec(v)?.[0]) ?? 0);
  const all = ruleOf(el, "border");
  const out = [0, 0, 0, 0].map(() => (all ? width(all.value) : 0));
  ["top", "right", "bottom", "left"].forEach((side, i) => {
    const one = ruleOf(el, `border-${side}`);
    if (one && (!all || wins(one.rank, all.rank))) out[i] = width(one.value);
  });
  return out;
}

const marginsX = (el) => sides(el, "margin")[1] + sides(el, "margin")[3];
const marginsY = (el) => sides(el, "margin")[0] + sides(el, "margin")[2];

/// The gaps of flex or grid box `el`: [between its lines, between its items].
function gapsOf(el) {
  if (!/flex|grid/.test(displayOf(el))) return [0, 0];
  const [row, column = row] = (cssOf(el, "gap") ?? "0").split(/\s+/).map((v) => length(v) ?? 0);
  return [row, column];
}

/// How `el` lays out what it holds: an svg is as large as its rules make it ("fixed"); a flex
/// box is a "column" or a "row"; a grid, a "grid"; a box of blocks only, a "column" of them;
/// any other, text and the boxes in its lines ("inline").
function layoutOf(el) {
  if (el.localName === "svg") return "fixed";
  const display = displayOf(el);
  if (/flex/.test(display)) return /^column/.test(cssOf(el, "flex-direction") ?? "") ? "column" : "row";
  if (/grid/.test(display)) return "grid";
  const items = itemsOf(el);
  const blocks = items.every((n) => n instanceof Element && /^(block|flex|grid|list-item|table)$/.test(displayOf(n)));
  return items.length && blocks ? "column" : "inline";
}

/// The width `n` takes on one line (its max-content width), border to border: its own width,
/// else what it holds side by side (the widest of a column's), its padding and border, at
/// least its min-width.
function widthOf(n) {
  if (n instanceof Text) return textWidth(n);
  const own = length(cssOf(n, "width"));
  if (own != null) return own;
  const [, pr, , pl] = sides(n, "padding");
  const [, br, , bl] = borders(n);
  const items = itemsOf(n);
  const widths = items.map(outerWidth);
  const content = layoutOf(n) === "column" ? Math.max(0, ...widths) : sum(widths) + gapsOf(n)[1] * Math.max(0, items.length - 1);
  return Math.max(length(cssOf(n, "min-width")) ?? 0, content + pl + pr + bl + br);
}
const outerWidth = (n) => (n instanceof Text ? textWidth(n) : widthOf(n) + marginsX(n));

/// `el` laid out `w` px wide, border to border: its height (its own, else what it holds, as
/// layoutOf lays it out, with its padding and border, at least its min-height) and how many
/// lines (or rows) its items take.
function layOut(el, w) {
  const own = length(cssOf(el, "height"));
  if (own != null) return { height: own, lines: 1 };
  const [pt, pr, pb, pl] = sides(el, "padding");
  const [bt, br, bb, bl] = borders(el);
  const inner = Math.max(0, w - pl - pr - bl - br);
  const items = itemsOf(el);
  const [rowGap, columnGap] = gapsOf(el);
  let content = { height: 0, lines: 0 };
  const layout = layoutOf(el);
  if (layout === "column") {
    content = { height: sum(items.map((n) => outerHeight(n, inner))) + rowGap * Math.max(0, items.length - 1), lines: items.length };
  } else if (layout === "row") content = rowOf(el, items, inner, columnGap, rowGap);
  else if (layout === "grid") content = gridOf(el, items, inner, columnGap, rowGap);
  else if (layout === "inline") content = textOf(el, items, inner);
  return { height: Math.max(length(withVars(el, cssOf(el, "min-height"))) ?? 0, content.height + pt + pb + bt + bb), lines: content.lines };
}
/// The height `n` takes `w` px wide, its margins with it (text: its lines).
const outerHeight = (n, w) => (n instanceof Text ? textLines(n, w) * lineHeight(n.parentNode) : layOut(n, w - marginsX(n)).height + marginsY(n));
const textLines = (t, w) => (nowrap(t.parentNode) ? 1 : Math.max(1, Math.ceil(textWidth(t) / Math.max(1, w))));

/// A flex row's items side by side at their own widths: onto lines `w` px wide where it wraps
/// (an item wider than a line takes one line, wrapping its own text), else on one line, where
/// its text gives up the width the other items need.
function rowOf(el, items, w, columnGap, rowGap) {
  let widths = items.map(outerWidth);
  if (cssOf(el, "flex-wrap") !== "wrap") {
    const gaps = columnGap * Math.max(0, items.length - 1);
    const boxes = sum(widths.filter((_, i) => !(items[i] instanceof Text))) + gaps;
    const texts = items.filter((n) => n instanceof Text).length;
    if (texts && sum(widths) + gaps > w) widths = items.map((n, i) => (n instanceof Text ? Math.max(0, w - boxes) / texts : widths[i]));
    return { height: Math.max(0, ...items.map((n, i) => outerHeight(n, widths[i]))), lines: items.length ? 1 : 0 };
  }
  const lines = [];
  items.forEach((n, i) => {
    const width = Math.min(widths[i], w);
    const line = lines.at(-1);
    if (line && line.width + columnGap + width <= w) {
      line.width += columnGap + width;
      line.height = Math.max(line.height, outerHeight(n, width));
    } else lines.push({ width, height: outerHeight(n, width) });
  });
  return { height: sum(lines.map((l) => l.height)) + rowGap * Math.max(0, lines.length - 1), lines: lines.length };
}

/// A grid's items, a row at a time: all in one row where they flow into columns
/// (grid-auto-flow: column), else as many to a row as its columns' least width (the minmax(Npx,
/// …) of an auto-fit or auto-fill repeat) lets fit in `w` px.
function gridOf(el, items, w, columnGap, rowGap) {
  if (!items.length) return { height: 0, lines: 0 };
  let perRow = items.length;
  if (cssOf(el, "grid-auto-flow") !== "column") {
    const least = /repeat\(auto-(?:fit|fill),\s*minmax\(([\d.]+)px/.exec(cssOf(el, "grid-template-columns") ?? "");
    perRow = least ? Math.max(1, Math.floor((w + columnGap) / (Number(least[1]) + columnGap))) : 1;
  }
  const rows = Math.ceil(items.length / perRow);
  const tallest = Math.max(...items.map((n) => outerHeight(n, Math.min(outerWidth(n), w))));
  return { height: rows * tallest + rowGap * (rows - 1), lines: rows };
}

/// Text and the boxes in its lines: as many lines as their width over `w` (one where it doesn't
/// wrap), each as tall as its line height or its tallest box.
function textOf(el, items, w) {
  if (!items.length) return { height: 0, lines: 0 };
  const lines = nowrap(el) ? 1 : Math.max(1, Math.ceil(sum(items.map(outerWidth)) / Math.max(1, w)));
  const boxes = items.filter((n) => n instanceof Element).map((n) => outerHeight(n, Math.min(outerWidth(n), w)));
  return { height: lines * Math.max(lineHeight(el), ...boxes), lines };
}

/// Whether flex item `el` grows, taking the room its column's other items leave (flex: 1).
const grows = (el) => Number((cssOf(el, "flex") ?? cssOf(el, "flex-grow") ?? "0").split(/\s+/)[0]) > 0;
/// Whether flex item `el` is as tall as what it holds, shrinking to the room its column's other
/// items leave where it holds more (flex: 0 1 auto).
const shrinks = (el) => {
  const [grow, shrink = "1", basis = "0"] = (cssOf(el, "flex") ?? "").split(/\s+/);
  return Number(grow) === 0 && Number(shrink) > 0 && basis === "auto";
};

/// The width and height of modal dialog `dialog` open in window `win` ({ vw, vh, bar }, `bar`
/// the width the page's scroll bar takes where the page scrolls), border to border: its own, no
/// more than its max-width and max-height, which are the browser's own for a modal dialog where
/// ui/app.css sets none (dialog:modal: 6px and 2em less than the window, the page's scroll bar
/// left out, while vw counts it).
function dialogSize(dialog, win) {
  const em = fontSize(dialog);
  const [width, height] = [["width", win.vw - (win.bar ?? 0)], ["height", win.vh]].map(([prop, room]) => {
    const max = cssOf(dialog, `max-${prop}`);
    const most = max == null ? room - 6 - 2 * em : length(max, { win, em, of: room }) ?? Infinity;
    return Math.min(length(cssOf(dialog, prop), { win, em, of: room }), most);
  });
  return { width, height };
}

/// The boxes from `dialog` down to `el` (`el` last, the dialog not), each with its width border
/// to border in the dialog open in window `win`: the dialog's own, then each box's in the one
/// it is in, less that one's padding and border and its own margins.
function pathIn(dialog, el, win) {
  const path = [];
  for (let n = el; n !== dialog; n = n.parentNode) path.unshift(n);
  let w = dialogSize(dialog, win).width;
  let box = dialog;
  return path.map((n) => {
    const [, pr, , pl] = sides(box, "padding");
    const [, br, , bl] = borders(box);
    w = w - pl - pr - bl - br - marginsX(n);
    box = n;
    return { el: n, width: w };
  });
}
/// `el`'s width border to border in `dialog`, open in window `win`.
const widthIn = (dialog, el, win) => pathIn(dialog, el, win).at(-1).width;

/// The height ui/app.css gives `el` in `dialog`, open in window `win`, border to border: the
/// dialog's own, then at each box down to `el` its own height (a % of the box it is in), or, in
/// a flex column, for the item that grows, the room its other items and its gaps leave, and for
/// one as tall as what it holds (flex: 0 1 auto), that height, no more than that room; at least
/// its min-height.
function heightIn(dialog, el, win) {
  let box = dialog;
  let h = dialogSize(dialog, win).height;
  for (const { el: n, width } of pathIn(dialog, el, win)) {
    const [pt, , pb] = sides(box, "padding");
    const [bt, , bb] = borders(box);
    const inner = h - pt - pb - bt - bb;
    let height = length(cssOf(n, "height"), { win, of: inner });
    if (height == null) {
      assert.ok(layoutOf(box) === "column" && (grows(n) || shrinks(n)), `${n.className || n.id} grows or shrinks in the column it is in`);
      const others = itemsOf(box).filter((m) => m !== n);
      const across = width + marginsX(n);
      const room = inner - sum(others.map((m) => outerHeight(m, across))) - gapsOf(box)[0] * others.length - marginsY(n);
      height = grows(n) ? room : Math.min(room, layOut(n, width).height);
    }
    h = Math.max(length(withVars(n, cssOf(n, "min-height")), { win }) ?? 0, height);
    box = n;
  }
  return h;
}

/// Whether `el` shows in the open dialog it is in: neither it nor a box it is in is hidden or
/// not displayed.
function shows(el) {
  for (let n = el; n instanceof Element; n = n.parentNode) {
    if (n.hidden || displayOf(n) === "none") return false;
    if (n.localName === "dialog") return n.open;
  }
  return false;
}
/// The words of `n` that show.
const shownText = (n) => (n instanceof Text ? n.data : shows(n) ? n.childNodes.map(shownText).join("") : "");

// ---------- a table's width, as the browser lays it out ----------

// A table as wide as its box (width: 100%) is wider, and its box scrolls sideways, only where its
// columns need more room: each column is as wide as the least width (min-content) of its widest
// cell, and the table, with border-spacing 0, as wide as its columns side by side. A cell's least
// width is its padding and border around the widest run of its content that no line can break,
// at least its min-width. Text runs whole where it doesn't wrap (white-space: nowrap); elsewhere
// a line may break at a space, and anywhere in a word where overflow-wrap is anywhere. A box in a
// line (a button, an icon) joins the run it is in; a flex row that doesn't wrap holds its items
// side by side, each at its least width, with its gaps. Text is at the fixed width per character
// the heights above use, wider than a browser's fonts, so the model errs toward a wider table.

/// How wide a classic scroll bar is, as Windows draws one: a box that scrolls down gives it that
/// much of its width (an overlay scroll bar takes none).
const SCROLL_BAR = 17;

/// Whether `n` is in the flow of the box it is in: text, or an element that shows and isn't
/// placed out of the flow.
const inFlow = (n) => n instanceof Text
  || (!n.hidden && displayOf(n) !== "none" && !/^(absolute|fixed)/.test(cssOf(n, "position") ?? ""));

/// The least width of element `el` (its min-content width), border to border: its own width,
/// else its padding and border around what it holds as narrow as its layout lets it be, at least
/// its min-width.
function leastWidth(el) {
  const em = fontSize(el);
  const own = length(cssOf(el, "width"), { em });
  if (own != null) return own;
  const [, pr, , pl] = sides(el, "padding");
  const [, br, , bl] = borders(el);
  const items = itemsOf(el);
  const outer = (n) => (n instanceof Text ? widestRun(el, [n]) : leastWidth(n) + marginsX(n));
  const layout = layoutOf(el);
  let content;
  if (layout === "row" && cssOf(el, "flex-wrap") !== "wrap") {
    content = sum(items.map(outer)) + gapsOf(el)[1] * Math.max(0, items.length - 1);
  } else if (layout === "inline") content = widestRun(el);
  else content = Math.max(0, ...items.map(outer));
  return Math.max(length(cssOf(el, "min-width"), { em }) ?? 0, content + pl + pr + bl + br);
}

/// The widest run of `nodes` (by default all of `box`'s own), in `box`'s lines, that no line can
/// break: a line breaks at a space where the text wraps (the space hangs at its end), and
/// anywhere where overflow-wrap is anywhere; a box in a line (a button, an svg) joins the run
/// it is in, and a block stands on its own.
function widestRun(box, nodes = box.childNodes) {
  let widest = 0;
  let run = 0;
  const end = () => {
    widest = Math.max(widest, run);
    run = 0;
  };
  const walk = (parent, list) => {
    for (const n of list.filter(inFlow)) {
      if (n instanceof Text) {
        const wraps = !nowrap(parent);
        const anywhere = wraps && inherited(parent, (m) => cssOf(m, "overflow-wrap")) === "anywhere";
        const font = { size: fontSize(parent), weight: 400, mono: mono(parent) };
        for (const ch of n.data.replace(/\s+/g, " ")) {
          if (wraps && ch === " ") {
            end();
            continue;
          }
          run += G.measure(ch, font);
          if (anywhere) end();
        }
      } else if (n.localName === "svg" || /^inline-/.test(displayOf(n))) run += leastWidth(n) + marginsX(n);
      else if (displayOf(n) === "inline") walk(n, n.childNodes);
      else {
        end();
        widest = Math.max(widest, leastWidth(n) + marginsX(n));
      }
    }
  };
  walk(box, nodes);
  end();
  return widest;
}

/// Table `table`'s least width, border to border, and each of its columns': as wide as the least
/// width of its widest cell, side by side (border-spacing 0).
function tableLeast(table) {
  const columns = [];
  for (const row of table.querySelectorAll("tr")) {
    row.children.forEach((cell, i) => {
      columns[i] = Math.max(columns[i] ?? 0, leastWidth(cell));
    });
  }
  const [, pr, , pl] = sides(table, "padding");
  const [, br, , bl] = borders(table);
  return { columns, width: sum(columns) + pl + pr + bl + br };
}

// ---------- plans ----------

/// When the cases' plans are seen, and the time `minutes` before it.
const NOW = Date.now();
const ago = (minutes) => NOW - minutes * 60_000;

/// A step of plan `plan` as GET /api/tasks gives it (docs/plan-view-data.md): its task `id`,
/// made with its plan 50 minutes ago.
const step = (plan, id, name, status, more = {}) => ({
  id, plan, step: name, status, target: "w1", provider: "copilot", prompt: `Do ${name}.`, started_ms: ago(50),
  plan_run: { started_ms: ago(50) }, ...more,
});

/// Plan `plan` under way, its tasks from `first`: part 1 (design, impl building on its work,
/// then pull request step ship-1) runs, and part 2 (docs, then pull request step ship-2) waits.
function running(plan = 7, first = 10) {
  return [
    step(plan, first, "design", "done", { finished_ms: ago(40), card: { peer: "w1", started_ms: ago(50) } }),
    step(plan, first + 1, "impl", "running", {
      after: ["design"], target: "w2", shape: { apply: "design" },
      progress: { phase: "running", text: "editing src/lib.rs" }, card: { peer: "w2", started_ms: ago(14) },
    }),
    step(plan, first + 2, "ship-1", "waiting", { after: ["impl"], pull_request: true }),
    step(plan, first + 3, "docs", "waiting", { after: ["ship-1"] }),
    step(plan, first + 4, "ship-2", "waiting", { after: ["docs"], pull_request: true }),
  ];
}

/// Plan 698's shape (as tests/plan_layout.test.cjs and tests/plan_graph.test.cjs have it): 19
/// steps in three parts, each ending in a pull request step.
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

/// Plan 698 under way, its steps as GET /api/tasks gives them (tasks 100 on): part 1's first
/// two steps done on w1 and its review running there, the others waiting; `waits`, its plan's
/// wait: lines, and `lines`, its steps (PLAN_698's by default).
function plan698(waits = [], lines = PLAN_698) {
  return lines.map((line, i) => {
    const [name, ...words] = line.split(" ");
    const more = { after: [], plan_run: { started_ms: ago(50), waits } };
    const title = [];
    for (let k = 0; k < words.length; k += 1) {
      if (words[k] === "after") more.after = words[++k].split(",");
      else if (words[k].startsWith("apply=")) more.shape = { apply: words[k].slice("apply=".length) };
      else if (words[k] === "approve") Object.assign(more, { approval: true, target: "@me" });
      else if (words[k] === "pr") more.pull_request = true;
      else title.push(words[k]);
    }
    const status = i < 2 ? "done" : i === 2 ? "running" : "waiting";
    if (status === "done") Object.assign(more, { finished_ms: ago(40 - 5 * i), card: { peer: "w1", started_ms: ago(50 - 5 * i) } });
    if (status === "running") Object.assign(more, { progress: { phase: "running", text: "reading the layout" }, card: { peer: "w1", started_ms: ago(30) } });
    return step(698, 100 + i, name, status, { ...more, prompt: `${title.join(" ")}.` });
  });
}

/// Plan 698's steps as its table showed them (#1539): 19 in three parts, each ending in a pull
/// request step; 13 of them run after the step whose work they apply, and none sets a model.
const PLAN_698_TABLE = [
  "account Add the account settings page",
  "account-tests after account apply=account Test the account page",
  "account-review after account-tests apply=account-tests Review the account page",
  "account-fixes after account-review apply=account-review Fix what the review found",
  "account-docs after account-fixes apply=account-fixes Document the account page",
  "account-polish after account-docs apply=account-docs Polish the account page",
  "account-pr after account-polish pr Open the account page's pull request",
  "billing after account-pr Add billing to the account page",
  "billing-tests after billing apply=billing Test billing",
  "billing-review after billing-tests apply=billing-tests Review billing",
  "billing-fixes after billing-review apply=billing-review Fix what the review found",
  "billing-docs after billing-fixes apply=billing-fixes Document billing",
  "billing-pr after billing-docs pr Open billing's pull request",
  "invoices after billing-pr Add invoices to the account page",
  "invoices-tests after invoices apply=invoices Test the invoices",
  "invoices-review after invoices-tests apply=invoices-tests Review the invoices",
  "invoices-fixes after invoices-review apply=invoices-review Fix what the review found",
  "invoices-docs after invoices-fixes apply=invoices-fixes Document the invoices",
  "invoices-pr after invoices-docs pr Open the invoices' pull request",
];

/// The peer plan 698's steps run on in its table: a machine's name, as long as many are.
const PEER = "dev-desktop-07";

/// Plan 698 under way as its table showed it (tasks 100 on), each step on PEER: part 1's first
/// two steps done and its review running, the others waiting; each step but the pull request
/// steps with its checks, and each part's first step with its issue.
function table698() {
  let issue = 1540;
  return plan698([], PLAN_698_TABLE).map((t) => {
    const first = !t.shape?.apply && !t.pull_request;
    return {
      ...t,
      target: PEER,
      card: t.card && { ...t.card, peer: PEER },
      shape: t.pull_request ? t.shape : { ...t.shape, checks: ["fmt", "clippy", "changed"] },
      ...(first ? { issue: { number: ++issue, url: `https://github.com/o/r/issues/${issue}` } } : {}),
    };
  });
}

/// Tasks shows `tasks`, as the page draws it on each change.
function tasksAre(tasks) {
  sandbox.state.tasks = tasks;
  sandbox.renderTasks();
}

/// Presses plan `plan`'s View graph in Tasks, from the keyboard's focus on it: the dialog's
/// graph box.
async function viewGraph(plan) {
  const button = $(`#plan-graph-btn-${plan}`);
  assert.equal(button.textContent, "View graph");
  button.focus();
  await fire(button, "click");
  assert.ok($("#graph-dialog").open, "View graph opens the graph dialog");
  return $("#graph-dialog-graph");
}

// ---------- the places ----------

/// A plan of two parts: pull request step ship with the steps that lead to it (impl building on
/// design's work), then docs after it.
const PLAN = [
  "design @w1:app Write the design.",
  "impl after design @w2:app apply=design verify=test Build it.",
  "ship after impl pr @w2:app",
  "docs after ship @w1:app Write the docs.",
].join("\n");

async function editorCases() {
  // The plan editor holds a plan; its owner chooses its Graph tab, which checks the plan too.
  const checked = [];
  answer = (url, options) => {
    assert.equal(url, "/api/plans/check");
    checked.push(JSON.parse(options.body).text);
    return { ok: true, problems: [], steps: 4, claims: 0 };
  };
  $("#plan-editor-text").value = PLAN;
  $("#plan-editor-page").hidden = false;
  // The window's address and history, as the editor's page keeps them.
  const pushed = [];
  sandbox.window = {
    location: { hash: "#plan/edit/text", pathname: "/", search: "" },
    history: {
      state: { planEditor: 1 },
      pushState(state, _, hash) {
        pushed.push([hash, state]);
        Object.assign(this, { state });
        sandbox.window.location.hash = hash;
      },
      replaceState: () => assert.fail("the address is replaced"),
    },
  };
  const tab = $("#plan-view").querySelectorAll('[role="radio"]').find((b) => b.textContent === "Graph");
  await fire(tab, "click");
  await settle();
  assert.equal($("#plan-editor-body").getAttribute("data-view"), "graph");
  // The view has its own address, after the one it came from in the history.
  assert.deepEqual(JSON.parse(JSON.stringify(pushed)), [["#plan/edit/graph", { planEditor: 2 }]]);
  delete sandbox.window;
  assert.deepEqual(checked, [PLAN]);
  const box = $("#plan-editor-graph");

  // It draws the plan view from the plan's text: a card per step, in plan order, each saying
  // its name, what it does, its kind and who runs it, and its checks; in parts, its pull
  // request step with the steps that lead to it and then the step after it, each part open; the
  // arrows no other path implies, solid where a step builds on another's work and dotted where it
  // only runs after it; and the legend says what each line means.
  const view = viewOf(box);
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.lines]), [
    ["design", { name: "design", title: "Write the design.", kind: "Model step · @w1:app" }],
    ["impl", { name: "impl", title: "Build it.", kind: "Model step · @w2:app", checks: "Checks: test" }],
    ["ship", { name: "ship", kind: "Pull request step · @w2:app" }],
    ["docs", { name: "docs", title: "Write the docs.", kind: "Model step · @w1:app" }],
  ]);
  assert.deepEqual(view.parts, [["ship", "true"], ["*", "true"]]);
  assert.deepEqual(view.arrows, ["design->impl apply", "impl->ship after", "ship->docs after"]);
  assert.deepEqual(view.legend.slice(0, 2), [
    "Solid arrow: builds on the work of the step it comes from (apply)", "Dotted arrow: runs after the step it comes from",
  ]);
  // With no status: no card shows one (no stripe's color, icon or words), nor says one in its
  // name; the parts count their steps rather than what is done; and there is no summary strip,
  // no Timeline, no status in the legend and no Status column in the table.
  for (const [id, c] of view.cards) {
    assert.deepEqual([c.status, c.icon, c.lines.status], [null, false, undefined], `${id} shows no status`);
    assert.equal(c.role, "button");
  }
  assert.equal(view.cards.get("impl").name,
    "impl, Build it, Model step · @w2:app, Checks: test, after design, applies the work of design. Edit it");
  assert.deepEqual(box.querySelectorAll('.pg-part [data-role="progress"]').map((t) => t.textContent), ["3 steps", "1 step · after part 1"]);
  assert.equal(view.strip, null);
  assert.deepEqual(view.views, ["Graph", "Table"]);
  assert.ok(!view.legend.some((l) => ["Waiting", "Running", "Done", "Failed"].includes(l)));
  assert.ok(!box.querySelectorAll(".pg-table thead th").some((th) => th.textContent === "Status"));

  // Its keys work as before: choosing the tab puts the focus on the first step; Right follows
  // its arrow; Enter edits the step in the side panel, at its first field; Escape there goes back
  // to it on the graph, not out of the editor.
  assert.equal(focusedStep(), "design");
  await press("ArrowRight");
  assert.equal(focusedStep(), "impl");
  await press("Enter");
  const panel = box.querySelector(".pd-panel");
  assert.equal(panel.querySelector(".pd-h").textContent, "Step impl");
  assert.equal(document.activeElement.getAttribute("data-key"), "name");
  assert.ok(panel.contains(document.activeElement));
  await press("Escape");
  assert.equal(focusedStep(), "impl");
  assert.ok(!$("#plan-editor-page").hidden, "Escape in the panel doesn't leave the editor");
  assert.equal(viewOf(box).cards.get("impl").el.getAttribute("aria-current"), "true", "the step edited stays chosen");

  // Drawn again as the text changes, still with no status.
  const longer = `${PLAN}\nreview after docs #qa:app Review the docs.`;
  $("#plan-editor-text").value = longer;
  await fire($("#plan-editor-text"), "input");
  await settle();
  const again = viewOf(box);
  assert.deepEqual([...again.cards.keys()], ["design", "impl", "ship", "docs", "review"]);
  assert.deepEqual(again.cards.get("review").lines, { name: "review", title: "Review the docs.", kind: "Squad step · #qa:app" });
  assert.ok([...again.cards.values()].every((c) => c.status === null && !c.icon));
  $("#plan-editor-page").hidden = true;
}

async function dialogCases() {
  // Plan 7 runs: its card in Tasks has View graph.
  tasksAre(running());
  const box = await viewGraph(7);
  const dialog = $("#graph-dialog");
  // Titled as the plan's card is, with its plan's ID.
  const title = `Plan 7 · started T${ago(50)}`;
  assert.equal($('[data-plan="7"] .task-title').textContent, title);
  assert.equal($("#graph-dialog-h").textContent, title);

  // The running plan's view: each card with its status as an icon, a color stripe and words;
  // the part that runs open and the one after it folded; its summary strip, a segment per step
  // in plan order; and its Graph, Timeline and Table.
  const view = viewOf(box);
  assert.equal(view.label, "Plan 7: 5 steps in 2 parts");
  assert.equal(box.querySelector(".pg-svg").getAttribute("width"), String(DIALOG_WIDTH), "laid out for the dialog's width");
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.status, c.icon, c.lines.status]), [
    ["design", "done", true, "Done on w1 in 10 min"],
    ["impl", "running", true, "Running on w2 for 14 min"],
    ["ship-1", "waiting", true, "Waiting for impl to finish"],
  ]);
  assert.deepEqual(view.parts, [["ship-1", "true"], ["ship-2", "false"]]);
  assert.deepEqual(view.strip, [
    "Step design: Done on w1 in 10 min", "Step impl: Running on w2 for 14 min", "Step ship-1: Waiting for impl to finish",
    "Step docs: Waiting for ship-1 to finish", "Step ship-2: Waiting for docs to finish",
  ]);
  assert.deepEqual(view.views, ["Graph", "Timeline", "Table"]);
  assert.equal(view.cards.get("impl").role, "button", "a step shows its task");

  // In a dialog that uses the window: up to about 1400 px wide and as tall as a dialog may be.
  // Its graph takes the height its heading and description leave, and the box of the Timeline or
  // the table fills it, scrolling in itself, never shrunk to a sliver; the drawing's canvas is as
  // tall as the drawing, up to that room, where it scrolls (#1395), never shrunk under 200 px or
  // the drawing's height (which the plan graph tells it); each is a region Tab stops on, so the
  // keys scroll it too.
  assert.deepEqual(["width", "height"].map((p) => cssOf(dialog, p)), ["min(1400px, calc(100vw - 32px))", "calc(100vh - 64px)"]);
  assert.deepEqual(["height", "max-height"].map((p) => cssOf(dialog.querySelector(".dialog-body"), p)), ["100%", "none"]);
  assert.deepEqual([box, box.querySelector(".pg")].map((el) => [cssOf(el, "flex"), cssOf(el, "min-height")]),
    [["1 1 auto", "0"], ["1 1 auto", "0"]]);
  for (const cls of ["pg-timeline-box", "pg-table-box"]) {
    const el = box.querySelector(`.${cls}`);
    assert.deepEqual(["flex", "min-height", "max-height", "overflow"].map((p) => cssOf(el, p)), ["1 1 0", "200px", "none", "auto"], cls);
  }
  const canvas = box.querySelector(".pg-canvas");
  assert.deepEqual(["flex", "min-height", "max-height", "overflow"].map((p) => cssOf(canvas, p)),
    ["0 1 auto", "min(200px, calc(var(--pg-drawn, 200px) + 2px))", "none", "auto"]);
  assert.equal(canvas.style["--pg-drawn"], `${box.querySelector(".pg-svg").getAttribute("height")}px`);
  for (const cls of ["pg-timeline-box", "pg-table-box"]) {
    const el = box.querySelector(`.${cls}`);
    assert.deepEqual([el.getAttribute("role"), el.getAttribute("tabindex")], ["region", "0"], cls);
    assert.ok(el.getAttribute("aria-label") || el.getAttribute("aria-labelledby"), `${cls} is named`);
  }

  // Its keys work as before: it opens with the focus on the first step; Right follows its
  // arrow; Enter shows the step's task in Tasks, closing the dialog.
  assert.equal(focusedStep(), "design");
  await press("ArrowRight");
  assert.equal(focusedStep(), "impl");
  await press("Enter");
  assert.ok(!dialog.open);
  assert.deepEqual(shownSteps, [11]);
  // Escape closes it, the focus back on View graph, even once its card was drawn again.
  const opener = $("#plan-graph-btn-7");
  await viewGraph(7);
  assert.equal(focusedStep(), "design");
  tasksAre(running());
  assert.notEqual($("#plan-graph-btn-7"), opener, "the plan's card was drawn again");
  await press("Escape");
  assert.ok(!dialog.open);
  assert.equal(document.activeElement, $("#plan-graph-btn-7"));

  // Another plan in its place, started the same minute, starts with its parts as the layout
  // opens them, though the last one had its second part opened.
  await viewGraph(7);
  await fire(toggleIn(box, "ship-2"), "click");
  assert.deepEqual(viewOf(box).parts, [["ship-1", "true"], ["ship-2", "true"]]);
  await press("Escape");
  tasksAre([...running(), ...running(8, 20)]);
  await viewGraph(8);
  assert.equal($("#graph-dialog-h").textContent, `Plan 8 · started T${ago(50)}`);
  assert.deepEqual(viewOf(box).parts, [["ship-1", "true"], ["ship-2", "false"]]);
  await press("Escape");
}

async function liveCases() {
  // Plan 7 runs, its graph open; the focus moves to impl, and the second part is opened.
  const tasks = running();
  tasksAre(tasks);
  const box = await viewGraph(7);
  await press("ArrowRight");
  assert.equal(focusedStep(), "impl");
  await fire(toggleIn(box, "ship-2"), "click");
  const seg = (id) => box.querySelectorAll(".psum-seg").find((b) => b.getAttribute("data-step") === id);
  const implSeg = seg("impl");
  /// The run moves on: the agent sends a step's task as it changes, as it does live.
  const moves = (i, change) => {
    tasks[i] = { ...tasks[i], ...change };
    sandbox.applyEvent({ type: "task", task: tasks[i] });
    sandbox.flushRedraws();
  };

  // impl is done and ship-1 starts: their cards, their segments and their part's progress say
  // so; the focus stays on impl and the part opened stays open.
  moves(1, { status: "done", finished_ms: ago(1), progress: undefined });
  moves(2, { status: "running", target: "w2", progress: { phase: "pull_request", text: "opening the pull request" }, card: { peer: "w2", started_ms: ago(1) } });
  let view = viewOf(box);
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.status, c.lines.status]), [
    ["design", "done", "Done on w1 in 10 min"],
    ["impl", "done", "Done on w2 in 13 min"],
    ["ship-1", "running", "Running on w2 for 1 min"],
    ["docs", "waiting", "Waiting for ship-1 to finish"],
    ["ship-2", "waiting", "Waiting for docs to finish"],
  ]);
  assert.equal(view.cards.get("ship-1").lines.now, "opening the pull request");
  assert.deepEqual(view.strip.slice(1, 3), ["Step impl: Done on w2 in 13 min", "Step ship-1: Running on w2 for 1 min"]);
  assert.equal(seg("impl"), implSeg, "the strip's segments change in place");
  assert.deepEqual(box.querySelectorAll('.pg-part [data-role="progress"]').map((t) => t.textContent),
    ["2/3 done · 1 running", "0/2 done · after part 1"]);
  assert.deepEqual(view.parts, [["ship-1", "true"], ["ship-2", "true"]]);
  assert.equal(focusedStep(), "impl");
  assert.ok(box.contains(document.activeElement));
  assert.equal($("#graph-dialog-h").textContent, `Plan 7 · started T${ago(50)}`);

  // On the Timeline, the rows move on too, and it stays chosen.
  await fire(viewChoice(box, "Timeline"), "click");
  const rows = () => box.querySelectorAll(".pg-timeline-box .ptl-row").map((r) => [r.getAttribute("data-step"), r.getAttribute("data-status")]);
  assert.deepEqual(rows().slice(0, 3), [["design", "done"], ["impl", "done"], ["ship-1", "running"]]);
  moves(2, { status: "done", finished_ms: ago(0), progress: undefined, pull: { number: 12, url: "https://github.com/o/r/pull/12" }, card: { peer: "w2", started_ms: ago(1), pull: { state: "merged" } } });
  assert.deepEqual(rows(), [["design", "done"], ["impl", "done"], ["ship-1", "done"], ["docs", "waiting"], ["ship-2", "waiting"]]);
  assert.equal(viewChoice(box, "Timeline").getAttribute("aria-checked"), "true");
  assert.ok(!box.querySelector(".pg-timeline-box").hidden);

  // In the table, a step's status moves on too, and it stays chosen.
  await fire(viewChoice(box, "Table"), "click");
  const statusOf = (id) => {
    const heads = box.querySelectorAll(".pg-table thead th").map((th) => th.textContent);
    const row = box.querySelectorAll(".pg-table tbody tr").find((r) => r.getAttribute("data-step") === id);
    return row.children[heads.indexOf("Status")].textContent;
  };
  assert.equal(statusOf("docs"), "Waiting");
  moves(3, { status: "running", progress: { phase: "running", text: "writing docs/guide.md" }, card: { peer: "w1", started_ms: ago(0) } });
  assert.equal(statusOf("docs"), "Running on w1 for less than a minute: writing docs/guide.md");
  assert.equal(viewChoice(box, "Table").getAttribute("aria-checked"), "true");

  // Another plan's step changing leaves this plan's view as it is.
  sandbox.applyEvent({ type: "task", task: step(8, 30, "other", "running") });
  sandbox.flushRedraws();
  assert.equal($("#graph-dialog-h").textContent, `Plan 7 · started T${ago(50)}`);
  await fire(viewChoice(box, "Graph"), "click");
  assert.deepEqual([...viewOf(box).cards.keys()], ["design", "impl", "ship-1", "docs", "ship-2"]);
  await press("Escape");
}

async function playbookCases() {
  // A built-in playbook, as GET /api/playbooks gives it, picked in Start from a playbook: its
  // plan names who runs each step with its variables, each with a default.
  const playbook = {
    name: "develop",
    description: "A change from its issue to its merged pull request",
    text: [
      "// A change from its issue to its merged pull request.",
      "claim: DEV-1 The change is made, with tests",
      "build @{{peer}}:{{folder}} issue={{issue}} verify={{quick}} claims=DEV-1 Make the change.",
      "review after build #{{reviewers}}:{{folder}} apply=build verify={{quick}} Review the change.",
      "accept after review approve @{{approver}} Accept the change.",
      "pull after accept pr @{{peer}}:{{folder}} Make the change",
      "release after pull approve @{{approver}} Release it.",
    ].join("\n"),
    vars: [["issue", "#12"], ["peer", "w1"], ["folder", "app"], ["reviewers", "qa"], ["quick", "test"], ["approver", "me"]]
      .map(([name, value]) => ({ name, default: value })),
    outline: { steps: ["Build it"], claims: [["DEV-1", "Made"]], needs: ["A peer"] },
  };
  vm.runInContext(`playbooks = ${JSON.stringify([playbook])};`, sandbox);
  $("#playbook-dialog").showModal();
  sandbox.showPlaybookDetail("develop");
  const detail = $("#playbook-detail");
  assert.ok(!detail.textContent.includes("null"), detail.textContent);
  const button = detail.querySelectorAll("button").find((b) => b.textContent === "View graph");
  button.focus();
  await fire(button, "click");
  assert.ok($("#graph-dialog").open);
  assert.equal($("#graph-dialog-h").textContent, "Playbook develop: its steps");

  // The plan view of its plan, its variables filled in, with no status, in the same dialog as a
  // running plan's: a card per step, its pull request step's part and the step after it, each
  // open; the arrows no other path implies, solid where a step builds on another's work; no
  // strip and no Timeline.
  const view = viewOf($("#graph-dialog-graph"));
  assert.equal(view.label, "Playbook develop: its steps: 5 steps in 2 parts");
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.lines]), [
    ["build", { name: "build", title: "Make the change.", kind: "Model step · @w1:app", checks: "Checks: test" }],
    ["review", { name: "review", title: "Review the change.", kind: "Squad step · #qa:app", checks: "Checks: test" }],
    ["accept", { name: "accept", title: "Accept the change.", kind: "Approval · @me" }],
    ["pull", { name: "pull", title: "Make the change", kind: "Pull request step · @w1:app" }],
    ["release", { name: "release", title: "Release it.", kind: "Approval · @me" }],
  ]);
  assert.deepEqual(view.parts, [["pull", "true"], ["*", "true"]]);
  assert.deepEqual(view.arrows, ["build->review apply", "review->accept after", "accept->pull after", "pull->release after"]);
  for (const [id, c] of view.cards) {
    assert.deepEqual([c.status, c.icon, c.lines.status, c.role], [null, false, undefined, "img"], `${id} shows no status and does nothing`);
  }
  assert.equal(view.strip, null);
  assert.deepEqual(view.views, ["Graph", "Table"]);

  // Its keys work as before: the focus on its first step, Right along its arrow, and Escape
  // closes it, back on View graph in the playbook's details.
  assert.equal(focusedStep(), "build");
  await press("ArrowRight");
  assert.equal(focusedStep(), "review");
  await press("Escape");
  assert.ok(!$("#graph-dialog").open && $("#playbook-dialog").open);
  assert.equal(document.activeElement, button);
  $("#playbook-dialog").close();
}

async function runCases() {
  // Evidence runs r7 and r8 of the same plan, as GET /api/runs/ID gives them: its pull request
  // step failed, so the step after it was skipped.
  const graph = [
    { id: "design", kind: "model", target: "@w1:app", model: "gpt-5.1", checks: [], after: [], status: "done",
      issue: { number: 21, url: "https://github.com/o/r/issues/21" } },
    { id: "impl", kind: "model", target: "@w2:app", checks: ["test"], after: ["design"], apply: "design", status: "done" },
    { id: "ship", kind: "pr", target: "@w2:app", after: ["impl"], status: "failed" },
    { id: "docs", kind: "model", target: "@w1:app", after: ["ship"], status: "skipped" },
  ];
  answer = (url) => {
    assert.ok(["/api/runs/r7", "/api/runs/r8"].includes(url), url);
    return {
      verdict: "Not proven: step ship failed", summary: { passed: false }, signatures: [], previews: [], documents: 0,
      pull_requests: [], workiq: [], e2e: 0, perf: 0, report: "# The run", graph,
    };
  };
  await sandbox.openRun("r7");
  assert.ok($("#run-dialog").open);
  // Its keys work as before: it opens on Close, and Tab reaches each step.
  assert.equal(document.activeElement, $("#run-close"));
  assert.ok(!$("#run-graph").hidden);
  const box = $("#run-graph-view");

  // The plan view of its steps, named by its run: each card with how it ended as an icon, a
  // color stripe and words; the part with the failed step open, the skipped one folded; the
  // legend says what each status means; no strip, and no Timeline for a run that ended.
  const view = viewOf(box);
  assert.equal(view.label, "Evidence run r7's steps: 4 steps in 2 parts");
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.status, c.icon, c.lines.status, c.role]), [
    ["design", "done", true, "Done", "img"], ["impl", "done", true, "Done", "img"], ["ship", "failed", true, "Failed", "img"],
  ]);
  assert.ok([...view.cards.values()].every((c) => c.el.getAttribute("tabindex") === "0"));
  assert.deepEqual(view.parts, [["ship", "true"], ["*", "false"]]);
  assert.deepEqual(view.arrows, ["design->impl apply", "impl->ship after"]);
  assert.ok(["Done", "Failed", "Skipped"].every((s) => view.legend.includes(s)), view.legend.join(" | "));
  assert.equal(view.strip, null);
  assert.deepEqual(view.views, ["Graph", "Table"]);

  // Another run opened in its place starts with its parts as the layout opens them, though the
  // part of the last one was folded.
  await fire(toggleIn(box, "ship"), "click");
  assert.deepEqual(viewOf(box).parts, [["ship", "false"], ["*", "false"]]);
  await sandbox.openRun("r8");
  const next = viewOf(box);
  assert.equal(next.label, "Evidence run r8's steps: 4 steps in 2 parts");
  assert.deepEqual(next.parts, [["ship", "true"], ["*", "false"]]);
  $("#run-dialog").close();
}

/// The button of the view in `box` that opens and closes How to read this.
const helpIn = (box) => box.querySelectorAll(".pg-tools button").find((b) => b.textContent === "How to read this");
/// How each of the view's explanations begins: what it shows, what each card says, its keys.
const EXPLAINED = ["Each step is a card", "Each step: its name", "Tab moves through the steps"];
/// `px` of `of` px, and how much of it that is.
const share = (px, of) => `${Math.round(px)} px of ${of} (${Math.round((100 * px) / of)}%)`;

async function roomCases() {
  // Plan 698 runs, its graph open in a window of 1024 × 768 px. The page scrolls in a window
  // this narrow (ui/app.css's @media (max-width: 1180px)), its scroll bar taking 17 px, and a
  // browser keeps a modal dialog 6px and 2em narrower than what is left: the dialog is 973 px
  // wide (its rule says 992) and 704 px tall (as tall as a dialog may be), and the graph is laid
  // out for its box's width.
  const dialog = $("#graph-dialog");
  const box = $("#graph-dialog-graph");
  const small = { vw: 1024, vh: 768, bar: SCROLL_BAR };
  assert.deepEqual(dialogSize(dialog, small), { width: 973, height: 704 });
  box.clientWidth = widthIn(dialog, box, small);
  tasksAre(plan698());
  await viewGraph(698);
  assert.equal(viewOf(box).label, "Plan 698: 19 steps in 3 parts");

  // It opens with the focus on the first step, layout, which a browser's focus event traces (the
  // fake page's focus() fires none): its two implied arrows are listed under the drawing, in the
  // canvas it scrolls in, so they take none of the graph's room.
  const canvas = box.querySelector(".pg-canvas");
  const viewport = (win) => heightIn(dialog, canvas, win) - borders(canvas)[0] - borders(canvas)[2];
  const untraced = viewport(small);
  assert.equal(focusedStep(), "layout");
  await fire(document.activeElement, "focus");
  const notes = box.querySelector(".pg-notes");
  assert.deepEqual(notes.querySelectorAll("li").map((li) => li.textContent), [
    "layout-review runs after layout: implied by layout → layout-check → layout-review",
    "layout-fix builds on layout's work: implied by layout → layout-check → layout-review → layout-fix",
  ]);
  assert.ok(shows(notes) && canvas.contains(notes), "listed in the canvas, under the drawing");
  // Under the dialog's heading, the summary strip and the toolbar, the graph's own viewport
  // (its canvas, less its border) takes at least 55% of the dialog's height, whatever it lists:
  // the drawing is taller, so its canvas takes all the room left and scrolls.
  const room = viewport(small);
  assert.equal(room, untraced, "what the canvas lists takes none of its room");
  assert.ok(room >= 0.55 * 704, `the graph's viewport is ${share(room, 704)}`);
  assert.ok(Number(box.querySelector(".pg-svg").getAttribute("height")) > room, "the drawing is taller than its viewport");
  // The strip is compact: its 19 segments on one row, and under them its counts, its running
  // step and when the plan started on one line. Segments that don't fit stay on one row,
  // which scrolls sideways.
  const segs = box.querySelector(".psum-segs");
  const line = box.querySelector(".psum-line");
  assert.equal(segs.children.length, 19);
  assert.deepEqual([layOut(segs, widthIn(dialog, segs, small)).lines, layOut(line, widthIn(dialog, line, small)).lines], [1, 1]);
  assert.deepEqual([layOut(segs, 19 * 24 - 1).lines, cssOf(segs, "overflow-x")], [1, "auto"]);

  // No paragraph that explains the view shows: only the strip's own lines, its running step
  // and when the plan started. How to read this, a button of the toolbar, shows them.
  const paragraphs = () => dialog.querySelectorAll("p").filter(shows).map((p) => p.textContent);
  assert.deepEqual(paragraphs(), ["Running: layout-review on w1", `Started T${ago(50)}`]);
  for (const words of EXPLAINED) assert.ok(!shownText(dialog).includes(words), `"${words}…" doesn't show`);
  const help = helpIn(box);
  await fire(help, "click");
  for (const words of EXPLAINED) assert.ok(paragraphs().some((p) => p.startsWith(words)), `"${words}…" shows once opened`);
  await fire(help, "click");
  assert.deepEqual(paragraphs(), ["Running: layout-review on w1", `Started T${ago(50)}`]);

  // The legend in short shows on one line under the toolbar while it fits, as it does here;
  // where the page finds it wider than its box, it hides, and the graph gets its line too.
  const key = box.querySelector(".pg-key");
  const keyRoom = widthIn(dialog, key, small);
  assert.ok(shows(key) && widthOf(key) <= keyRoom, `the legend in short is ${widthOf(key)} px wide, in ${keyRoom}`);
  assert.equal(layOut(key, keyRoom).lines, 1);
  Object.assign(key, { scrollWidth: keyRoom + 1, clientWidth: keyRoom });
  tasksAre(plan698());
  assert.ok(!shows(key) && viewport(small) > room, "a legend in short that doesn't fit gives its line to the graph");
  Object.assign(key, { scrollWidth: widthOf(key), clientWidth: keyRoom });
  tasksAre(plan698());
  assert.ok(shows(key));

  // The Timeline and the table take the graph's room, and its legend's line too.
  for (const [name, cls] of [["Timeline", "pg-timeline-box"], ["Table", "pg-table-box"]]) {
    await fire(viewChoice(box, name), "click");
    const el = box.querySelector(`.${cls}`);
    const height = heightIn(dialog, el, small) - borders(el)[0] - borders(el)[2];
    assert.ok(height > room, `the ${name}'s box is ${share(height, 704)}`);
  }
  await fire(viewChoice(box, "Graph"), "click");

  // In a window of 1440 × 900 px, where the page doesn't scroll (its panes do), the dialog 1400
  // px wide and 836 px tall, the same; and with a wait: line, its chip joins the counts, the
  // running step and the time on their line where there is room.
  const large = { vw: 1440, vh: 900 };
  assert.deepEqual(dialogSize(dialog, large), { width: 1400, height: 836 });
  box.clientWidth = widthIn(dialog, box, large);
  tasksAre(plan698([{ wait: "#1393", state: "waiting", open: true, text: "Waiting for #1393 to merge" }]));
  assert.ok(viewport(large) >= 0.55 * 836, `the graph's viewport is ${share(viewport(large), 836)}`);
  assert.ok(shows(box.querySelector(".psum-waits")));
  assert.equal(layOut(line, widthIn(dialog, line, large)).lines, 1);
  await press("Escape");
  assert.ok(!dialog.open);
}

async function helpCases() {
  // Plan 7 runs, its graph open.
  tasksAre(running());
  const box = await viewGraph(7);
  const dialog = $("#graph-dialog");
  // How to read this is a button of the view's toolbar that controls what explains the view:
  // what it shows, the legend in full, what each card says and the keys. Closed at first, none
  // of it shows.
  const help = helpIn(box);
  assert.ok(help, "How to read this is a button of the toolbar");
  const about = document.getElementById(help.getAttribute("aria-controls"));
  assert.ok(about && box.contains(about), "it controls a part of the view");
  const explanations = EXPLAINED.map((words) => about.querySelectorAll("p").find((p) => p.textContent.startsWith(words)));
  assert.ok(explanations.every(Boolean), "what the view shows, what each card says and the keys are in it");
  const legend = about.querySelector(".pg-legend");
  assert.ok(legend.textContent.includes("Solid arrow: builds on the work of the step it comes from (apply)"));
  const closed = () => {
    assert.equal(help.getAttribute("aria-expanded"), "false");
    assert.ok(![about, ...explanations, legend].some(shows));
    for (const words of EXPLAINED) assert.ok(!shownText(dialog).includes(words), `"${words}…" doesn't show`);
  };
  closed();

  // Its drawing, a group the focus comes into first, is described by them all the same
  // (aria-describedby), shown or not: what the view shows, what each card says, then the keys.
  // The dialog doesn't say them again.
  const svg = box.querySelector(".pg-svg");
  const description = () => {
    const ids = svg.getAttribute("aria-describedby").split(" ");
    assert.deepEqual(ids.map((id) => document.getElementById(id)), explanations);
    return ids.map((id) => document.getElementById(id).textContent).join(" ");
  };
  const said = description();
  assert.match(said, /^Each step is a card with its status, its kind and who runs it\. A solid arrow /);
  assert.match(said, /Over the graph, a strip has a segment per step.* Each step: its name, .* Tab moves through the steps in plan order/);
  assert.equal(dialog.getAttribute("aria-describedby"), null);

  // Pressed, it opens them under the toolbar, the focus staying on it.
  help.focus();
  await fire(help, "click");
  assert.equal(help.getAttribute("aria-expanded"), "true");
  assert.ok([about, ...explanations, legend].every(shows));
  assert.equal(box.querySelector(".pg-tools").nextElementSibling, about);
  assert.equal(document.activeElement, help);
  assert.equal(description(), said);
  // Drawn again as the plan moves on, they stay open.
  const moved = running();
  moved[1] = { ...moved[1], status: "done", finished_ms: ago(1), progress: undefined };
  tasksAre(moved);
  assert.ok(help.getAttribute("aria-expanded") === "true" && shows(about));
  assert.equal(description(), said);
  // Pressed again, it closes them; they still describe the drawing.
  await fire(help, "click");
  closed();
  assert.equal(description(), said);
  await press("Escape");
  assert.ok(!dialog.open);
}

async function tableCases() {
  // Plan 698 runs, as its table showed it, its graph open in a window of 1024 × 768 px (the
  // dialog 973 px wide, as the page's scroll bar and a browser's margin for a modal dialog leave
  // it: see roomCases), on its table.
  const dialog = $("#graph-dialog");
  const box = $("#graph-dialog-graph");
  const small = { vw: 1024, vh: 768, bar: SCROLL_BAR };
  assert.equal(dialogSize(dialog, small).width, 973);
  box.clientWidth = widthIn(dialog, box, small);
  const tasks = table698();
  tasksAre(tasks);
  await viewGraph(698);
  assert.equal(viewOf(box).label, "Plan 698: 19 steps in 3 parts");
  await fire(viewChoice(box, "Table"), "click");
  const tableBox = box.querySelector(".pg-table-box");
  assert.ok(shows(tableBox));
  const heads = () => tableBox.querySelectorAll("thead th").map((th) => th.textContent);
  const cell = (id, head) => {
    assert.ok(heads().includes(head), `the table has ${head}`);
    return tableBox.querySelectorAll("tbody tr").find((r) => r.getAttribute("data-step") === id).children[heads().indexOf(head)];
  };

  // What a step runs after and the step whose work it applies share one column, Depends on,
  // the step it applies marked so: 13 steps run after the step they apply, which their cells
  // say once. No step sets a model, so there is no Model column.
  assert.deepEqual(heads(), ["Step", "Kind", "Runs on", "Depends on", "Checks", "Status", "Links"]);
  const deps = tasks.map((t) => cell(t.step, "Depends on").textContent);
  assert.deepEqual(deps.slice(0, 8), [
    "—", "account (applies)", "account-tests (applies)", "account-review (applies)", "account-fixes (applies)",
    "account-docs (applies)", "account-polish", "account-pr",
  ]);
  assert.equal(deps.filter((d, i) => d === `${tasks[i].after[0]} (applies)`).length, 13);

  // The table is no wider than its box, so the box doesn't scroll sideways. Its rows are taller
  // than the box, which scrolls down, so a scroll bar takes some of the box's width.
  const table = tableBox.querySelector("table");
  assert.deepEqual(["width", "border-spacing"].map((p) => cssOf(table, p)), ["100%", "0"]);
  const body = tableBox.querySelector("tbody td");
  const [pt, , pb] = sides(body, "padding");
  const rowHeight = lineHeight(body) + pt + pb + borders(body)[2];
  assert.ok(table.querySelectorAll("tr").length * rowHeight > heightIn(dialog, tableBox, small), "its box scrolls down");
  const [, boxRight, , boxLeft] = sides(tableBox, "padding");
  const room = widthIn(dialog, tableBox, small) - boxLeft - boxRight - borders(tableBox)[1] - borders(tableBox)[3] - SCROLL_BAR;
  const least = tableLeast(table);
  const columns = heads().map((h, i) => `${h} ${Math.round(least.columns[i])}`).join(", ");
  assert.ok(least.width <= room, `the table is at least ${Math.round(least.width)} px wide, in ${room} px: ${columns}`);

  // Once a step sets a model, the Model column shows, after Depends on: that step's model, and
  // "—" for the others.
  tasks[4] = {
    ...tasks[4], shape: { ...tasks[4].shape, model: "claude-opus-5.5" },
    card: { model: { name: "claude-opus-5.5", from: "step", default: false } },
  };
  tasksAre(tasks);
  assert.deepEqual(heads(), ["Step", "Kind", "Runs on", "Depends on", "Model", "Checks", "Status", "Links"]);
  assert.deepEqual(["account-docs", "account-fixes", "account-pr"].map((id) => cell(id, "Model").textContent), ["claude-opus-5.5", "—", "—"]);
  await fire($("#graph-close"), "click");
  assert.ok(!dialog.open);
}

async function fitCases() {
  // A plan of one step, waiting for a slot on its peer, as the UX check's one-row plan (#1395),
  // its graph open in a window of 1024 × 768 px (the dialog 973 × 704 px: see roomCases). As a
  // browser has it, the graph's box is as wide as the dialog lays it out only while the dialog
  // is open: closed, it has no width.
  const dialog = $("#graph-dialog");
  const box = $("#graph-dialog-graph");
  let wide = 0;
  Object.defineProperty(box, "clientWidth", {
    configurable: true, get: () => (dialog.open ? wide : 0), set: (w) => { wide = w; },
  });
  const small = { vw: 1024, vh: 768, bar: SCROLL_BAR };
  box.clientWidth = widthIn(dialog, box, small);
  tasksAre([step(9, 200, "fix-readme-provider-table", "waiting", { target: "review-bot-3", prompt: "Fix the README's provider table." })]);
  // The widths View graph lays the plan out for.
  const planLayout = vm.runInContext("planLayout", sandbox);
  const layout = planLayout.layout;
  const laidFor = [];
  planLayout.layout = (list, options) => {
    laidFor.push(options.width);
    return layout(list, options);
  };
  await viewGraph(9);
  assert.equal(viewOf(box).label, "Plan 9: 1 step");
  // It is laid out for the dialog's own width from its first drawing, at 100% (#1676): the
  // dialog opens first, so the graph is never laid out for the width it takes while hidden and
  // then shown in the dialog's box.
  assert.deepEqual([...new Set(laidFor)], [box.clientWidth], "laid out for the dialog's width only");
  planLayout.layout = layout;
  // Its drawing is as tall as its card and the margins around it (tests/plan_graph.test.cjs
  // `fit`), and its canvas as tall as the drawing and its border: no taller than its row needs,
  // though the dialog has more room, which the table, chosen, fills.
  const canvas = box.querySelector(".pg-canvas");
  const svg = box.querySelector(".pg-svg");
  const card = box.querySelector(".pg-node .pg-box");
  const drawn = Number(svg.getAttribute("height"));
  const { pad } = vm.runInContext("planLayout.SIZE", sandbox);
  assert.equal(drawn, Number(card.getAttribute("height")) + 2 * pad, "the drawing: its card and the margins around it");
  const [top, , bottom] = borders(canvas);
  assert.equal(heightIn(dialog, canvas, small), drawn + top + bottom, "the canvas: the drawing and its border");
  await fire(viewChoice(box, "Table"), "click");
  const tableBox = box.querySelector(".pg-table-box");
  assert.ok(heightIn(dialog, tableBox, small) > 2 * (drawn + top + bottom), `the table's box fills the room: ${heightIn(dialog, tableBox, small)} px`);
  await fire(viewChoice(box, "Graph"), "click");
  // In a window too short for the dialog's other parts and the drawing, the canvas still shows
  // the whole drawing (its least height), and the dialog's body scrolls instead.
  const short = { vw: 1024, vh: 360, bar: SCROLL_BAR };
  assert.equal(heightIn(dialog, canvas, short), drawn + top + bottom);
  // In a window of 1440 × 900 px, the same.
  const large = { vw: 1440, vh: 900 };
  box.clientWidth = widthIn(dialog, box, large);
  tasksAre([step(9, 200, "fix-readme-provider-table", "waiting", { target: "review-bot-3", prompt: "Fix the README's provider table." })]);
  assert.equal(heightIn(dialog, canvas, large), Number(svg.getAttribute("height")) + top + bottom);
  await press("Escape");
  assert.ok(!dialog.open);
}

/// A plan whose core and docs run in parallel, joined by a fan-in (#2309): join applies the work
/// of both, core's first, review builds on join's, and ship opens one pull request with all of it.
const FAN_IN = [
  "core @w1:app verify=test Change src/export.rs.",
  "docs @w2:app Change docs/export.md.",
  "join after core,docs @w1:app apply=core,docs Join the work of core and docs.",
  "review after join @w1:app apply=join Review the whole change.",
  "ship after review pr @w1:app",
].join("\n");

/// What the legend says of a fan-in's arrows, in full and in short.
const FAN_IN_LEGEND = "Solid arrows into one step: a fan-in, which joins the work of the steps they come from (apply=a,b)";
const FAN_IN_KEY = "Joins their work (fan-in)";

async function fanInCases() {
  // The plan editor holds the plan; its owner chooses its Graph tab.
  answer = (url) => {
    assert.equal(url, "/api/plans/check");
    return { ok: true, problems: [], steps: 5, claims: 0 };
  };
  $("#plan-editor-text").value = FAN_IN;
  $("#plan-editor-page").hidden = false;
  const tab = (name) => $("#plan-view").querySelectorAll('[role="radio"]').find((b) => b.textContent === name);
  await fire(tab("Graph"), "click");
  await settle();
  const box = $("#plan-editor-graph");
  const view = viewOf(box);

  // core and docs run in parallel: stacked in one layer, each card saying which step runs in
  // parallel with it. join, the fan-in, comes after them, a solid arrow from each step whose work
  // it applies, and its card names them, in the order it applies them.
  assert.deepEqual([...view.cards].map(([id, c]) => [id, c.lines]), [
    ["core", { name: "core", title: "Change src/export.rs.", kind: "Model step · @w1:app", parallel: "In parallel with docs", checks: "Checks: test" }],
    ["docs", { name: "docs", title: "Change docs/export.md.", kind: "Model step · @w2:app", parallel: "In parallel with core" }],
    ["join", {
      name: "join", title: "Join the work of core and docs.", kind: "Model step · @w1:app",
      "fan-in": "Fan-in: joins the work of core and docs",
    }],
    ["review", { name: "review", title: "Review the whole change.", kind: "Model step · @w1:app" }],
    ["ship", { name: "ship", kind: "Pull request step · @w1:app" }],
  ]);
  const place = (id) => view.cards.get(id).el.getAttribute("transform").match(/^translate\(([\d.]+) ([\d.]+)\)$/).slice(1).map(Number);
  assert.ok(place("core")[0] === place("docs")[0] && place("docs")[1] > place("core")[1], "core and docs are stacked in one layer");
  assert.ok(place("join")[0] > place("core")[0], "join comes after them");
  assert.deepEqual(view.arrows, ["core->join apply", "docs->join apply", "join->review apply", "review->ship after"]);
  // Their names say it too: the fan-in's says the steps it joins once.
  assert.equal(view.cards.get("join").name,
    "join, Join the work of core and docs, Model step · @w1:app, Fan-in: joins the work of core and docs, after core, docs. Edit it");
  assert.equal(view.cards.get("core").name, "core, Change src/export.rs, Model step · @w1:app, In parallel with docs, Checks: test. Edit it");
  assert.equal(view.cards.get("review").name, "review, Review the whole change, Model step · @w1:app, after join, applies the work of join. Edit it");
  // The legend says what the arrows into a fan-in are, in full and in short, and How to read
  // this what its card and theirs say.
  assert.deepEqual(view.legend.slice(0, 3), [
    "Solid arrow: builds on the work of the step it comes from (apply)", FAN_IN_LEGEND, "Dotted arrow: runs after the step it comes from",
  ]);
  const key = () => box.querySelectorAll(".pg-key li").map((li) => li.textContent);
  assert.deepEqual(key().slice(0, 3), ["Builds on its work (apply)", FAN_IN_KEY, "Runs after it"]);
  const intro = () => box.querySelector(".pg-intro").textContent;
  assert.ok(intro().includes("Steps that can run at the same time are stacked in one column. A fan-in joins the work of several steps, a"
    + " solid arrow from each: its card names them, and each of them that runs in parallel with another says which."), intro());
  // The table marks each step whose work the fan-in applies.
  await fire(viewChoice(box, "Table"), "click");
  const heads = box.querySelectorAll(".pg-table thead th").map((th) => th.textContent);
  const dependsOn = (id) => box.querySelectorAll(".pg-table tbody tr").find((r) => r.getAttribute("data-step") === id)
    .children[heads.indexOf("Depends on")].textContent;
  assert.deepEqual(["core", "docs", "join", "review", "ship"].map(dependsOn),
    ["—", "—", "core (applies), docs (applies)", "join (applies)", "review"]);
  await fire(viewChoice(box, "Graph"), "click");

  // In the Builder, join no longer waits for docs: it no longer applies docs's work either, and
  // keeps core's. Drawn again, the plan has no fan-in, and looks as such a plan always has: no
  // step says what runs in parallel with it, and the legend and How to read this say nothing of
  // fan-ins. The Builder's cards use a select's options and toggleAttribute, as the browser has
  // them, which the fake page doesn't.
  Object.defineProperty(Element.prototype, "options", { configurable: true, get() { return this.querySelectorAll("option"); } });
  Element.prototype.toggleAttribute ??= function toggleAttribute(name, force) {
    const on = force === undefined ? !this.hasAttribute(name) : Boolean(force);
    if (on) this.setAttribute(name, "");
    else this.removeAttribute(name);
    return on;
  };
  await fire(tab("Builder"), "click");
  await settle();
  // Its Start from shows the fan-in's list, in order, read-only: one choice would drop the others.
  const startFrom = $("#plan-builder").querySelector('[data-key="s2-apply"]');
  assert.equal(startFrom.localName, "input");
  assert.equal(startFrom.value, "core, docs");
  assert.ok(startFrom.hasAttribute("readonly"));
  const waits = $("#plan-builder").querySelector('[data-key="s2-after-docs"]');
  assert.equal(waits.checked, true);
  waits.checked = false;
  await fire(waits, "change");
  assert.equal($("#plan-editor-text").value.split("\n")[2], "join after core @w1:app apply=core Join the work of core and docs.");
  await fire(tab("Graph"), "click");
  await settle();
  const joined = viewOf(box);
  // docs leads to no pull request now: it is in the part after the last one.
  assert.deepEqual([...joined.cards].map(([id, c]) => [id, c.lines["fan-in"], c.lines.parallel]),
    ["core", "join", "review", "ship", "docs"].map((id) => [id, undefined, undefined]));
  assert.deepEqual(joined.arrows, ["core->join apply", "join->review apply", "review->ship after"]);
  assert.equal(joined.cards.get("join").name,
    "join, Join the work of core and docs, Model step · @w1:app, after core, applies the work of core. Edit it");
  assert.deepEqual(joined.legend.slice(0, 2), ["Solid arrow: builds on the work of the step it comes from (apply)", "Dotted arrow: runs after the step it comes from"]);
  assert.ok(!joined.legend.includes(FAN_IN_LEGEND) && !key().includes(FAN_IN_KEY));
  assert.ok(!intro().includes("fan-in"), intro());
  $("#plan-editor-page").hidden = true;

  // A plan card's View graph, as the plan runs: core done, docs running, join waiting for it.
  // Each step's task gives the steps whose work it applies (its shape's apply: a list for the
  // fan-in).
  tasksAre([
    step(9, 40, "core", "done", { finished_ms: ago(30), shape: { checks: ["test"] }, card: { peer: "w1", started_ms: ago(45) } }),
    step(9, 41, "docs", "running", {
      target: "w2", progress: { phase: "running", text: "editing docs/export.md" }, card: { peer: "w2", started_ms: ago(20) },
    }),
    step(9, 42, "join", "waiting", { after: ["core", "docs"], shape: { apply: ["core", "docs"] } }),
    step(9, 43, "review", "waiting", { after: ["join"], shape: { apply: "join" } }),
    step(9, 44, "ship", "waiting", { after: ["review"], pull_request: true }),
  ]);
  const live = viewOf(await viewGraph(9));
  assert.equal(live.label, "Plan 9: 5 steps");
  assert.deepEqual([...live.cards].map(([id, c]) => [id, c.lines.status, c.lines["fan-in"], c.lines.parallel]), [
    ["core", "Done on w1 in 15 min", undefined, "In parallel with docs"],
    ["docs", "Running on w2 for 20 min", undefined, "In parallel with core"],
    ["join", "Waiting for docs to finish", "Fan-in: joins the work of core and docs", undefined],
    ["review", "Waiting for join to finish", undefined, undefined],
    ["ship", "Waiting for review to finish", undefined, undefined],
  ]);
  assert.deepEqual(live.arrows, ["core->join apply", "docs->join apply", "join->review apply", "review->ship after"]);
  assert.ok(live.legend.includes(FAN_IN_LEGEND), live.legend.join(" | "));
  await press("Escape");
  assert.ok(!$("#graph-dialog").open);

  // An evidence run's report, as GET /api/runs/ID gives its steps: the fan-in's apply a list.
  const graph = [
    { id: "core", kind: "model", target: "@w1:app", checks: ["test"], after: [], status: "done" },
    { id: "docs", kind: "model", target: "@w2:app", after: [], status: "done" },
    { id: "join", kind: "model", target: "@w1:app", after: ["core", "docs"], apply: ["core", "docs"], status: "done" },
    { id: "review", kind: "model", target: "@w1:app", after: ["join"], apply: "join", status: "done" },
    { id: "ship", kind: "pr", target: "@w1:app", after: ["review"], status: "failed" },
  ];
  answer = (url) => {
    assert.equal(url, "/api/runs/r9");
    return {
      verdict: "Not proven: step ship failed", summary: { passed: false }, signatures: [], previews: [], documents: 0,
      pull_requests: [], workiq: [], e2e: 0, perf: 0, report: "# The run", graph,
    };
  };
  await sandbox.openRun("r9");
  const run = viewOf($("#run-graph-view"));
  assert.deepEqual([...run.cards].map(([id, c]) => [id, c.status, c.lines["fan-in"], c.lines.parallel]), [
    ["core", "done", undefined, "In parallel with docs"],
    ["docs", "done", undefined, "In parallel with core"],
    ["join", "done", "Fan-in: joins the work of core and docs", undefined],
    ["review", "done", undefined, undefined],
    ["ship", "failed", undefined, undefined],
  ]);
  assert.deepEqual(run.arrows, ["core->join apply", "docs->join apply", "join->review apply", "review->ship after"]);
  $("#run-dialog").close();
}

async function undoCases() {
  // The plan editor holds a plan with a claim its first step proves; its owner is in the
  // Builder. A removal runs at once, with no question, and offers its Undo (#2672).
  answer = (url) => {
    assert.equal(url, "/api/plans/check");
    return { ok: true, problems: [], steps: 2, claims: 1 };
  };
  const text = ["claim: C-1 The export works.", "a @w1:app claims=C-1 verify=test Do a.", "b after a @w1:app Do b."].join("\n");
  $("#plan-editor-text").value = text;
  $("#plan-editor-page").hidden = false;
  Object.defineProperty(Element.prototype, "options", { configurable: true, get() { return this.querySelectorAll("option"); } });
  Element.prototype.toggleAttribute ??= function toggleAttribute(name, force) {
    const on = force === undefined ? !this.hasAttribute(name) : Boolean(force);
    if (on) this.setAttribute(name, "");
    else this.removeAttribute(name);
    return on;
  };
  const tab = (name) => $("#plan-view").querySelectorAll('[role="radio"]').find((b) => b.textContent === name);
  await fire(tab("Builder"), "click");
  await settle();
  const builder = $("#plan-builder");
  const button = (label) => builder.querySelectorAll("button").find((b) => b.getAttribute("aria-label") === label);
  const undo = () => builder.querySelector(".undo-inline");

  // Remove step b: gone from the text at once; under the steps, its Undo says what went and for
  // how long; the focus is on + Add a step.
  await fire(button("Remove step b"), "click");
  await settle();
  assert.ok(!$("#confirm-dialog")?.open, "no question");
  assert.deepEqual($("#plan-editor-text").value.split("\n").filter((l) => /^[ab] /.test(l)).map((l) => l[0]), ["a"]);
  assert.equal(undo().parentNode.getAttribute("data-section"), "steps");
  assert.equal(undo().querySelector("span").textContent, "Step b removed: Undo brings it back for 5 minutes.");
  assert.equal(document.activeElement.getAttribute("data-key"), "add-step");
  // Its Undo puts the plan's text back as it was, and the focus on the card it brought back.
  undo().querySelector("button").focus();
  await fire(undo().querySelector("button"), "click");
  await settle();
  assert.equal($("#plan-editor-text").value, text);
  assert.equal(undo(), null);
  assert.equal(document.activeElement.getAttribute("data-key"), "s1-id");

  // Remove claim C-1, which step a proves: the claim goes from the text, and from step a's
  // claims; the Undo is under the claims, and stays as the cards are drawn again.
  await fire(button("Remove claim C-1"), "click");
  await settle();
  const removed = $("#plan-editor-text").value;
  assert.ok(!removed.includes("C-1"), removed);
  assert.equal(undo().parentNode.getAttribute("data-section"), "claims");
  assert.equal(document.activeElement.getAttribute("data-key"), "add-claim");
  await fire(builder.querySelector('[data-key="add-step"]'), "click");
  await settle();
  assert.equal(undo().parentNode.getAttribute("data-section"), "claims", "drawn again, the Undo is still offered");
  // The plan changed since: Undo refuses, saying why, rather than lose that change, and stays.
  await fire(undo().querySelector("button"), "click");
  await settle();
  assert.equal(undo().querySelector(".form-error").textContent,
    "The plan changed since it was removed: Undo would lose that change.");
  assert.notEqual($("#plan-editor-text").value, text);
  // Another plan in the editor: the Undo goes as the Builder draws it.
  $("#plan-editor-text").value = text;
  await fire(tab("Graph"), "click");
  await settle();
  await fire(tab("Builder"), "click");
  await settle();
  assert.equal(undo(), null);
  assert.equal(sandbox.undoOffered("plan-builder:remove"), null);
  $("#plan-editor-page").hidden = true;
}

const sections = {
  editor: editorCases, dialog: dialogCases, live: liveCases, playbook: playbookCases, run: runCases, room: roomCases, help: helpCases,
  table: tableCases, fit: fitCases, fanin: fanInCases, undo: undoCases,
};
const section = process.argv[2];
assert.ok(sections[section], `unknown section ${section}`);
Promise.resolve(sections[section]()).then(() => console.log(`ok: ${section}`), (err) => {
  console.error(err);
  process.exit(1);
});
