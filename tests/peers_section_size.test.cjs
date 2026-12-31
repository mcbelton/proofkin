// How large Settings › Peers and allowlist is with 11 peers (#4448), run by tests/ui.rs: the
// whole page (tests/whole-page.cjs) opens it on tests/peers-section-fixture.cjs, and this
// prints the section's height on a page 958 px wide and the elements its two lists hold, and
// fails over the limits below. If a change of the section goes over one, make the page smaller:
// don't raise the limit.
//
// The fake page has no layout, so the height is worked out from ui/app.css's own rules, as
// tests/peers_full_view.test.cjs does its columns: an estimate, the same on every machine, not
// a browser's measurement. Text is as wide as tests/plan_layout.test.cjs takes it to be: 0.56
// of its font size a character. A browser measured 5,761 px on the boss #4448 was written on,
// whose peers and squads the fixture's are like.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { $, answer, load, navigate, pageErrors, settle, version } = require("./whole-page.cjs");
const { MACHINES, PEERS, state } = require("./peers-section-fixture.cjs");

const PAGE = 958;
/// The section is lower than this, in px (5,700 before #4448), and its two lists together hold
/// at most this many elements (854 before).
const LIMITS = { height: 1600, elements: 440 };
const CHAR = 0.56;

// ---------- the stylesheet ----------
/// `text` split where `at` says, outside brackets.
function split(text, at) {
  const parts = [""];
  let depth = 0;
  for (const ch of text) {
    if ("([".includes(ch)) depth += 1;
    if (")]".includes(ch)) depth -= 1;
    if (depth === 0 && at.test(ch)) parts.push("");
    else parts[parts.length - 1] += ch;
  }
  return parts.map((p) => p.trim()).filter(Boolean);
}

/// Whether an at-rule styles a light page PAGE px wide: only its width counts.
function applies(at) {
  const query = /^@media\s+(.*)$/.exec(at)?.[1];
  if (!query || /,|\bnot\b|\bor\b/.test(query)) return false;
  return [...query.matchAll(/\(([^)]*)\)/g)].every(([, feature]) => {
    const [name, value] = feature.split(":").map((s) => s.trim());
    return (name === "min-width" && PAGE >= parseFloat(value)) || (name === "max-width" && PAGE <= parseFloat(value));
  });
}

/// Ids, then classes, attributes and pseudo-classes, then tags, as one number to sort by.
function specificity(selector) {
  const count = (re) => (selector.match(re) ?? []).length;
  return count(/#[\w-]+/g) * 10_000 + count(/\.[\w-]+|\[[^\]]*\]|:(?!not)[\w-]+/g) * 100 + count(/(?:^|[\s>(])[a-z][\w-]*/gi);
}

const rules = [];
{
  const css = fs.readFileSync(path.join(__dirname, "..", "ui", "app.css"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
  const blocks = [];
  for (const [, at, selectors, body] of css.matchAll(/(@[^{}]*)\{|([^{}]+)\{([^{}]*)\}|\}/g)) {
    if (at !== undefined) blocks.push(applies(at.trim()));
    else if (selectors === undefined) blocks.pop();
    else if (blocks.every(Boolean)) {
      const decls = split(body, /;/).map((d) => [d.slice(0, d.indexOf(":")).trim(), d.slice(d.indexOf(":") + 1).trim()]);
      for (const selector of split(selectors, /,/)) {
        rules.push({ parts: split(selector.replace(/>/g, " > "), /\s/), weight: specificity(selector), decls });
      }
    }
  }
  rules.sort((a, b) => a.weight - b.weight);
}

/// Whether `node` matches a selector's `parts`: the fake page reads all but `>` and `:empty`,
/// and what it can't read (:hover, ::before, +) doesn't style the plain state measured here.
function matches(node, parts, i = parts.length - 1) {
  const part = parts[i].replace(":empty", "");
  if (part !== parts[i] && (node.children.length || node.textContent)) return false;
  if (!node.matches(part || "*")) return false;
  if (i === 0) return true;
  if (parts[i - 1] === ">") return Boolean(node.parentElement) && matches(node.parentElement, parts, i - 2);
  for (let up = node.parentElement; up; up = up.parentElement) if (matches(up, parts, i - 1)) return true;
  return false;
}

const INHERITED = ["font-size", "font-weight", "line-height", "white-space"];
const BLOCKS = ["div", "section", "ul", "li", "p", "h2", "h3"];
const px = (v) => parseFloat(v) || 0;
const styles = new Map();
/// `node`'s style: a browser's own for its tag, what it inherits, then the stylesheet's rules,
/// with the shorthands a box's size needs written out.
function style(node) {
  if (styles.has(node)) return styles.get(node);
  const up = node.parentElement ? style(node.parentElement) : { "font-size": "16px", "line-height": "1.5" };
  const s = { display: BLOCKS.includes(node.localName) ? "block" : "inline" };
  for (const name of INHERITED) s[name] = up[name];
  if (node.localName === "button") Object.assign(s, { display: "inline-block", "white-space": "normal" });
  if (["p", "h3"].includes(node.localName)) Object.assign(s, { "margin-top": "1em", "margin-bottom": "1em" });
  const set = (name, value) => {
    const sides = value.split(/\s+/);
    if (name === "font") {
      const size = /([\d.]+px)\/([\d.]+)/.exec(value);
      if (value === "inherit") for (const n of INHERITED.slice(0, 3)) s[n] = up[n];
      else if (size) Object.assign(s, { "font-size": size[1], "line-height": size[2] });
    } else if (name === "padding" || name === "margin") {
      const [top, right = top, bottom = top, left = right] = sides;
      Object.assign(s, { [`${name}-top`]: top, [`${name}-right`]: right, [`${name}-bottom`]: bottom, [`${name}-left`]: left });
    } else if (name === "border") {
      for (const side of ["top", "right", "bottom", "left"]) s[`border-${side}`] = value;
    } else if (name === "gap") {
      Object.assign(s, { "row-gap": sides[0], "column-gap": sides.at(-1) });
    } else if (name === "flex") {
      const [grow, shrink = "1", basis = "0px"] = value === "none" ? ["0", "0", "auto"] : sides;
      Object.assign(s, { "flex-grow": grow, "flex-shrink": shrink, "flex-basis": basis });
    } else s[name] = value === "inherit" ? up[name] : value;
  };
  for (const { parts, decls } of rules) {
    let styled = false;
    try {
      styled = matches(node, parts);
    } catch { /* a selector the fake page can't read */ }
    if (styled) for (const [name, value] of decls) set(name, value.replace(/\s*!important$/, ""));
  }
  for (const side of ["margin-top", "margin-bottom"]) {
    if (/em$/.test(s[side] ?? "")) s[side] = `${px(s[side]) * px(s["font-size"])}px`;
  }
  styles.set(node, s);
  return s;
}

// ---------- the layout ----------
const sum = (list) => list.reduce((a, b) => a + b, 0);
const isText = (item) => item.nodeType === 3;
const edges = (s, side) => px(s[`padding-${side}`]) + px(s[`border-${side}`]);
const across = (s) => edges(s, "left") + edges(s, "right");
const margins = (s, a, b) => px(s[`margin-${a}`]) + px(s[`margin-${b}`]);
const lineOf = (s) => px(s["line-height"]) * (/px$/.test(s["line-height"]) ? 1 : px(s["font-size"]));
/// What `node` lays out: its shown children, and its text.
const itemsOf = (node) => node.childNodes.filter((c) => (isText(c) ? c.textContent.trim()
  : c.nodeType === 1 && !c.hasAttribute("hidden") && !["absolute", "fixed"].includes(style(c).position) && style(c).display !== "none"));
const isRow = (s) => /flex$/.test(s.display) && s["flex-direction"] !== "column";
const isBox = (node) => /^(inline-)?(flex|grid|block)$/.test(style(node).display) || node.localName === "svg";

/// The words and boxes `node`'s lines hold: each its width, its line's height, and the space
/// before it.
function runs(node, out = { list: [], space: 0 }) {
  const s = style(node);
  const char = CHAR * px(s["font-size"]);
  for (const item of itemsOf(node).length ? node.childNodes : []) {
    if (isText(item)) {
      const whole = s["white-space"] === "nowrap";
      for (const part of whole ? [item.textContent] : item.textContent.split(/(\s+)/)) {
        if (!part) continue;
        if (!part.trim()) {
          out.space = char;
          continue;
        }
        // A line may also break after a word's hyphen.
        for (const word of whole ? [part.trim()] : part.split(/(?<=\w-)(?=\w)/)) {
          out.list.push({ width: word.length * char, height: lineOf(s), space: out.space });
          out.space = 0;
        }
      }
    } else if (itemsOf(node).includes(item)) {
      if (isBox(item)) {
        const wide = natural(item);
        const own = style(item);
        out.list.push({
          width: wide + margins(own, "left", "right"), height: height(item, wide) + margins(own, "top", "bottom"), space: out.space,
        });
        out.space = 0;
      } else runs(item, out);
    }
  }
  return out;
}

const holdsBlocks = (node) => itemsOf(node).some((c) => !isText(c) && style(c).display === "block");

/// How wide `item` (a node, or text of `parent`) is on one line.
function natural(item, parent) {
  if (isText(item)) return item.textContent.trim().length * CHAR * px(style(parent)["font-size"]);
  const s = style(item);
  if (/px$/.test(s.width ?? "")) return px(s.width);
  const items = itemsOf(item);
  const widths = () => items.map((c) => natural(c, item) + (isText(c) ? 0 : margins(style(c), "left", "right")));
  if (isRow(s)) return across(s) + sum(widths()) + px(s["column-gap"]) * Math.max(0, items.length - 1);
  if (/flex$|grid$/.test(s.display) || holdsBlocks(item)) return across(s) + Math.max(0, ...widths());
  return across(s) + sum(runs(item).list.map((r, i) => r.width + (i ? r.space : 0)));
}

/// The height of a paragraph's `list` of runs, broken into lines `width` px wide, each at
/// least `least` px high.
function linesHeight(list, width, least) {
  if (!list.length) return 0;
  const lines = [];
  let used = Infinity;
  for (const run of list) {
    if (used + run.space + run.width > width + 0.01) {
      // A word longer than the line breaks anywhere.
      const over = Math.max(1, Math.ceil(run.width / width - 0.001));
      for (let i = 0; i < over; i += 1) lines.push(least);
      used = run.width - (over - 1) * width;
    } else used += run.space + run.width;
    lines[lines.length - 1] = Math.max(lines.at(-1), run.height);
  }
  return sum(lines);
}

/// The height of a flex row's `items`, `width` px wide inside: its lines, each as high as its
/// highest item once they grew or shrank to fit it.
function rowHeight(node, s, items, width) {
  const gap = px(s["column-gap"]);
  const lines = [[]];
  for (const item of items) {
    const own = isText(item) ? {} : style(item);
    const basis = own["flex-basis"] ?? "auto";
    const margin = margins(own, "left", "right");
    const base = basis === "auto" ? natural(item, node) : /%$/.test(basis) ? (parseFloat(basis) / 100) * width : px(basis);
    const line = lines.at(-1);
    const used = sum(line.map((x) => x.base + x.margin + gap));
    const box = { item, own, base, margin, grow: px(own["flex-grow"]), shrink: parseFloat(own["flex-shrink"] ?? "1") };
    if (s["flex-wrap"] === "wrap" && line.length && used + base + margin > width + 0.01) lines.push([box]);
    else line.push(box);
  }
  return sum(lines.map((line) => {
    const free = width - sum(line.map((x) => x.base + x.margin)) - gap * (line.length - 1);
    const by = (x) => (free > 0 ? x.grow : x.shrink * x.base);
    const shares = sum(line.map(by));
    return Math.max(...line.map((x) => {
      const wide = x.base + (shares ? (free * by(x)) / shares : 0);
      return isText(x.item) ? textHeight(x.item, node, wide) : height(x.item, wide) + margins(x.own, "top", "bottom");
    }));
  })) + px(s["row-gap"]) * (lines.length - 1);
}

function textHeight(text, parent, width) {
  const s = style(parent);
  const char = CHAR * px(s["font-size"]);
  const words = text.textContent.trim().split(/\s+/);
  return linesHeight(words.map((w) => ({ width: w.length * char, height: lineOf(s), space: char })), width, lineOf(s));
}

/// The height of `node`'s box, `width` px wide with its padding and border.
function height(node, width) {
  const s = style(node);
  if (/px$/.test(s.height ?? "")) return px(s.height);
  const inner = width - across(s);
  const items = itemsOf(node);
  let content;
  if (isRow(s)) content = items.length ? rowHeight(node, s, items, inner) : 0;
  else if (/flex$|grid$/.test(s.display) || holdsBlocks(node)) {
    assert.ok(!s["grid-template-columns"], `a grid of columns isn't laid out here: ${node.className}`);
    content = sum(items.map((c) => {
      if (isText(c)) return textHeight(c, node, inner);
      const own = style(c);
      const start = (own["align-self"] ?? s["align-items"]) === "flex-start" || own.display === "inline-block";
      const room = inner - margins(own, "left", "right");
      return height(c, start ? Math.min(room, natural(c)) : room) + margins(own, "top", "bottom");
    })) + px(s["row-gap"]) * Math.max(0, items.length - 1);
  } else content = linesHeight(runs(node).list, inner, lineOf(s));
  return Math.max(px(s["min-height"]), content + edges(s, "top") + edges(s, "bottom"));
}

/// How wide the section is on the page: Settings' column beside its links.
function sectionWidth(section) {
  const body = section.closest(".settings-body");
  const page = section.closest(".settings-page");
  const wide = Math.min(PAGE - across(style(page)), px(style(body)["max-width"]));
  const columns = style(body)["grid-template-columns"];
  const links = /^(\d+)px minmax\(0, 1fr\)$/.exec(columns);
  assert.ok(links || columns === "minmax(0, 1fr)", `Settings' columns are ${columns}`);
  return links ? wide - Number(links[1]) - px(style(body)["column-gap"]) : wide;
}

/// The section's size: its height and its cards', and how many elements each list holds.
function measure() {
  const section = $("#settings-peers");
  const width = sectionWidth(section);
  const list = $("#trust-list");
  const card = list.closest(".card");
  const inside = width - across(style(card));
  return {
    width,
    height: Math.round(height(section, width)),
    allowlistGroups: list.children.map((li) => Math.round(height(li, inside))),
    allowlistRows: list.querySelectorAll("li.peer").map((li) => Math.round(height(li, inside))),
    allowlistElements: list.querySelectorAll("*").length,
    squadsRows: $("#squad-list").children.map((li) => Math.round(height(li, inside))),
    squadsElements: $("#squad-list").querySelectorAll("*").length,
  };
}

(async () => {
  answer("GET /api/state", { ...state, me: { ...state.me, version } });
  answer("GET /api/invites", []);
  await load();
  navigate("#settings/peers");
  await settle();
  assert.deepEqual(pageErrors, []);

  // The boss of #4448: what a later change of the section is measured on.
  const count = (key) => PEERS.filter((p) => p[key]).length;
  assert.equal(PEERS.length, 11);
  assert.deepEqual([...new Set(PEERS.map((p) => p.machine))].sort(), Object.keys(MACHINES).sort());
  assert.deepEqual(["worker", "other", "granted", "paused"].map(count), [3, 1, 1, 1]);

  // Both lists are drawn whole, so what is measured is what the page shows.
  assert.equal($("#settings-peers").hidden, false);
  const text = (node) => node.textContent;
  assert.deepEqual($("#trust-list").querySelectorAll(".peer-head .name").map(text).sort(), PEERS.map((p) => p.name).sort());
  assert.deepEqual($("#squad-list").querySelectorAll(".who .name").map(text), state.squads.map((s) => `#${s.name}`));
  assert.equal($("#squad-list").querySelectorAll(".squad-faces .avatar").length,
    state.squads.filter((s) => !s.built_in).flatMap((s) => s.members).length);

  const size = measure();
  for (const [name, value] of Object.entries(size)) {
    assert.ok([value].flat().every((n) => Number.isFinite(n) && n > 0), `${name}: ${value}`);
  }
  assert.ok(size.height > size.allowlistGroups.reduce((a, b) => a + b, 0), "the section holds its groups");

  console.log(`ok: Settings › Peers and allowlist with ${PEERS.length} peers, ${PAGE} px wide (section ${size.width} px)
  section height: ${size.height} px, from the stylesheet's rules
  allowlist: ${size.allowlistElements} elements; groups ${size.allowlistGroups.join(", ")} px; rows ${size.allowlistRows.join(", ")} px
  squads: ${size.squadsElements} elements; rows ${size.squadsRows.join(", ")} px`);
  const elements = size.allowlistElements + size.squadsElements;
  assert.ok(size.height < LIMITS.height, `the section is ${size.height} px high, not under ${LIMITS.height}`);
  assert.ok(elements <= LIMITS.elements, `its lists hold ${elements} elements, over ${LIMITS.elements}`);
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
