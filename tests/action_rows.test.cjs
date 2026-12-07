// Rows pairing wrapping text with an action (#1116): buttons never break inside a word, and
// the action keeps its size while the text takes the rest. `stylesheet` checks ui/app.css's
// rules; `narrow` lays out the allowed host row of Settings › Remote access in a fake page: a
// small flex-row model fed by the stylesheet's own declarations, at a 317 px sidebar's width.
// `head` lays out the Tasks card's head (#1262) with the same model at narrow and wide widths.
const assert = require("node:assert/strict");
const fs = require("node:fs");

const css = fs.readFileSync(process.argv[2], "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const section = process.argv[3];

// Every rule as [selector, declarations], @media blocks' inner rules included.
const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap(([, sel, body]) => {
  const decls = {};
  for (const part of body.split(";")) {
    const i = part.indexOf(":");
    if (i > 0) decls[part.slice(0, i).trim()] = part.slice(i + 1).trim();
  }
  return sel.split(",").map((s) => [s.trim(), decls]);
});
const declsOf = (selector) => {
  const found = rules.filter(([s]) => s === selector);
  assert(found.length, `no rule for ${selector}`);
  return Object.assign({}, ...found.map(([, d]) => d));
};

// A tiny selector matcher: compound selectors (tag, classes) with descendant and `>` combinators.
const node = (tag, classes, parent, text) => ({ tag, classes, parent, text });
const matchesCompound = (n, compound) => {
  const not = compound.match(/^(.*):not\(([^()]*)\)$/);
  if (not) return matchesCompound(n, not[1]) && !matchesCompound(n, not[2]);
  const m = compound.match(/^([a-z]*)((?:\.[\w-]+)*)$/);
  if (!m) return false;
  if (m[1] && m[1] !== n.tag) return false;
  return m[2].split(".").filter(Boolean).every((c) => n.classes.includes(c));
};
const matches = (n, selector) => {
  if (/[[\]@+~*#]/.test(selector) || /:(?!not\()/.test(selector)) return false;
  const parts = selector.replace(/\s*>\s*/g, " > ").split(/\s+/);
  const walk = (el, i) => {
    if (!el || !matchesCompound(el, parts[i])) return false;
    if (i === 0) return true;
    if (parts[i - 1] === ">") return walk(el.parent, i - 2);
    for (let up = el.parent; up; up = up.parent) if (walk(up, i - 1)) return true;
    return false;
  };
  return walk(n, parts.length - 1);
};
// The cascade: higher specificity wins, then the later rule.
const specificity = (s) => (s.match(/\.[\w-]+/g) ?? []).length * 10
  + (s.replace(/:not\(|\)/g, " ").match(/(^|[\s>])[a-z]+/g) ?? []).length;
const style = (n) => Object.assign({}, ...rules.map((r, i) => [r, i]).filter(([[s]]) => matches(n, s))
  .sort(([[a], i], [[b], j]) => specificity(a) - specificity(b) || i - j).map(([[, d]]) => d));
const inherited = (n, prop) => {
  for (let up = n; up; up = up.parent) if (style(up)[prop]) return style(up)[prop];
  return "normal";
};

// Text: every character CH px wide; 1ch is CH px. A section may set CH to its text's size.
let CH = 7;
const px = (v) => v.endsWith("ch") ? parseFloat(v) * CH : parseFloat(v) || 0;
const lengthOf = (v) => /^[\d.]+(px|ch)$/.test(v ?? "") ? px(v) : null;
const words = (text) => text.split(" ");
const anywhere = (n) => inherited(n, "overflow-wrap") === "anywhere";
const nowrap = (n) => inherited(n, "white-space") === "nowrap";
const wraps = (n) => style(n)["flex-wrap"] === "wrap";
const sum = (values) => values.reduce((t, v) => t + v, 0);
// The gap between a row's items: a two-value gap is "row column".
const columnGap = (n) => {
  const g = (style(n).gap ?? "0").split(/\s+/);
  return px(g[1] ?? g[0]);
};
// A node with `kids` is a flex row itself: its items side by side, or (if it wraps) its widest.
const minContent = (n) => {
  if (lengthOf(style(n).width) !== null) return lengthOf(style(n).width);
  if (n.kids) {
    const mins = n.kids.map(outerMin);
    return wraps(n) ? Math.max(...mins) : sum(mins) + columnGap(n) * (n.kids.length - 1);
  }
  if (anywhere(n)) return CH;
  if (nowrap(n)) return maxContent(n);
  return Math.max(...words(n.text).map((w) => w.length * CH));
};
const maxContent = (n) => {
  if (lengthOf(style(n).width) !== null) return lengthOf(style(n).width);
  if (n.kids) return sum(n.kids.map(outerMax)) + columnGap(n) * (n.kids.length - 1);
  return n.text.length * CH;
};
const lines = (n, width) => {
  if (n.kids) return undefined;
  if (nowrap(n)) return 1;
  if (anywhere(n)) return Math.max(1, Math.ceil(maxContent(n) / Math.max(width, CH)));
  let count = 1, used = 0;
  for (const w of words(n.text)) {
    const need = (used ? used + CH : 0) + w.length * CH;
    if (used && need > width) { count += 1; used = w.length * CH; } else used = need;
  }
  return count;
};
const padding = (n) => {
  const p = (style(n).padding ?? "0").split(/\s+/).map(px);
  const b = style(n).border;
  const border = b && b !== "0" && b !== "none" ? 2 : 0;
  return 2 * (p[1] ?? p[0]) + border;
};
// An item's smallest and largest width: its content's with padding and border, at least its
// min-width; `min-width: 0` lets it shrink to nothing.
function outerMin(n) {
  const minWidth = style(n)["min-width"];
  if (minWidth === "0") return 0;
  return Math.max(minContent(n) + padding(n), lengthOf(minWidth) ?? 0);
}
function outerMax(n) {
  return Math.max(maxContent(n) + padding(n), outerMin(n));
}
const flexOf = (n) => {
  const f = style(n).flex;
  if (f === "none") return [0, 0, "auto"];
  if (!f) return [0, 1, "auto"];
  const [g, s = "1", b = "0"] = f.split(/\s+/);
  return [parseFloat(g), parseFloat(s), b];
};

/** Lays the row's children out; returns each child's width and line of the row. */
function layoutRow(row, children, width) {
  const s = style(row);
  const gap = columnGap(row);
  const items = children.map((n) => {
    const [grow, shrink, basis] = flexOf(n);
    const pad = padding(n);
    const min = outerMin(n);
    const base = basis === "auto" ? maxContent(n) + pad : px(basis);
    return { n, grow, shrink, base, min, pad, size: Math.max(base, min) };
  });
  const rows = [[]];
  let used = 0;
  for (const it of items) {
    const line = rows[rows.length - 1];
    const need = (line.length ? used + gap : 0) + it.size;
    if (s["flex-wrap"] === "wrap" && line.length && need > width) {
      rows.push([it]);
      used = it.size;
    } else {
      line.push(it);
      used = need;
    }
  }
  rows.forEach((line, index) => {
    for (const it of line) it.line = index;
    for (let round = 0; round < line.length; round += 1) {
      const free = width - gap * (line.length - 1) - line.reduce((t, it) => t + it.size, 0);
      if (Math.abs(free) < 0.01) break;
      const open = line.filter((it) => free > 0 ? it.grow > 0 : it.shrink > 0 && it.size > it.min);
      const weight = open.reduce((t, it) => t + (free > 0 ? it.grow : it.shrink * it.base), 0);
      if (!weight) break;
      for (const it of open) {
        const share = free * (free > 0 ? it.grow : it.shrink * it.base) / weight;
        it.size = Math.max(it.min, it.size + share);
      }
    }
  });
  return items.map((it) => ({ width: it.size, line: it.line, lines: lines(it.n, it.size - it.pad) }));
}

if (section === "stylesheet") {
  assert.equal(declsOf(".btn")["overflow-wrap"], "normal");
  for (const selector of [".ui-hosts li > .btn", ".share-team > .btn"]) {
    assert.equal(declsOf(selector).flex, "none", selector);
  }
  for (const selector of [".ui-hosts li", ".share-team"]) {
    assert.equal(declsOf(selector)["flex-wrap"], "wrap", selector);
  }
  for (const selector of [".ui-hosts li > span", ".share-team > span"]) {
    assert.equal(declsOf(selector)["min-width"], "0", selector);
    assert.match(declsOf(selector).flex, /^1 /, selector);
  }
  // #1262: a card's title never shrinks below its text; its head's actions wrap below it,
  // aligned to the end, and its buttons keep one-line labels.
  const head = node("div", ["card-head", "panel-head"], null);
  const title = style(node("span", ["card-title"], head));
  assert.notEqual(title["min-width"], "0", "a card's title shrinks below its text");
  assert.notEqual(title.overflow, "hidden", "a card's title clips its text");
  assert.equal(declsOf(".card-head")["flex-wrap"], "wrap");
  const actions = node("span", ["head-actions"], head);
  assert.equal(style(actions)["flex-wrap"], "wrap");
  assert.equal(style(actions)["justify-content"], "flex-end");
  assert.equal(style(actions)["margin-left"], "auto");
  const button = style(node("button", ["btn", "small"], actions));
  assert.equal(button["white-space"], "nowrap", "a head button's label wraps");
  assert.equal(button.flex, "none", "a head button shrinks");
  console.log("ok: buttons keep their words whole and list actions don't shrink");
} else if (section === "narrow") {
  // The facts list's value column in a 317 px sidebar is about 200 px wide.
  const dd = node("dd", [], node("dl", ["facts"], null));
  const column = node("div", ["facts-models"], dd);
  const li = node("li", [], node("ul", ["share-list", "ui-hosts"], column));
  const host = node("span", ["mono"], li, "abc123-7420.usw2.devtunnels.ms");
  const how = node("span", ["muted", "small"], li, "needs a GitHub sign-in");
  const remove = node("button", ["btn", "small", "danger"], li, "Remove");
  assert.equal(anywhere(remove), false, "the button inherits overflow-wrap: anywhere");
  const [h, , button] = layoutRow(li, [host, how, remove], 200);
  assert.equal(button.lines, 1, `Remove breaks over ${button.lines} lines`);
  assert(button.width >= maxContent(remove), `Remove is squeezed to ${button.width} px`);
  assert(h.lines > 1, "the host name wraps");
  assert(button.line > h.line, "Remove wraps under the host name");
  // A pane wide enough keeps them on one line.
  const wide = layoutRow(li, [host, how, remove], 900);
  assert.deepEqual(wide.map((r) => [r.line, r.lines]), [[0, 1], [0, 1], [0, 1]]);
  console.log("ok: in a narrow pane Remove keeps its one-line label and the host name wraps");
} else if (section === "head") {
  // #1262: the Tasks head of ui/index.html, its heading beside the button ui/layout.js adds to
  // collapse the card, with the note and Select failed shown (the visually hidden reason is out
  // of the flow). Its labels are 12.5 px text: a character is about 6.25 px wide.
  CH = 6.25;
  const head = node("div", ["card-head", "panel-head"], node("section", [], null));
  const title = node("span", ["card-title"], head);
  title.kids = [node("button", ["card-toggle"], title, ""), node("h2", [], title, "Tasks")];
  const actions = node("span", ["head-actions"], head);
  actions.kids = [
    node("span", ["muted", "small"], actions, "2 failed, kept until you clear them"),
    node("button", ["btn", "small"], actions, "Select failed"),
    node("button", ["btn", "small"], actions, "Clear finished"),
    node("span", ["count"], actions, "9"),
  ];
  const buttons = [1, 2];
  // No line of a row is wider than the row.
  const fits = (row, laid, width) => {
    const perLine = new Map();
    for (const r of laid) perLine.set(r.line, [...(perLine.get(r.line) ?? []), r.width]);
    for (const [line, widths] of perLine) {
      const used = sum(widths) + columnGap(row) * (widths.length - 1);
      assert(used <= width + 0.01, `line ${line} is ${used} px wide in ${width} px`);
    }
  };
  for (const width of [340, 410, 460, 560]) {
    const [t, a] = layoutRow(head, [title, actions], width);
    assert(t.width >= maxContent(title) - 0.01, `at ${width} px the title is squeezed to ${t.width} px`);
    fits(head, [t, a], width);
    const laid = layoutRow(actions, actions.kids, a.width);
    fits(actions, laid, a.width);
    for (const i of buttons) {
      const label = actions.kids[i].text;
      assert.equal(laid[i].lines, 1, `at ${width} px ${label} breaks over ${laid[i].lines} lines`);
      assert(laid[i].width >= outerMax(actions.kids[i]) - 0.01, `at ${width} px ${label} is squeezed`);
    }
    // The items keep their order: each on the line of the one before or a later one.
    laid.forEach((r, i) => assert(i === 0 || r.line >= laid[i - 1].line, `item ${i} moves up`));
    if (width < 560) {
      assert(a.line > t.line, `at ${width} px the actions stay beside the title`);
    } else {
      assert.equal(a.line, t.line, "a wide head's actions wrap");
      assert(laid.every((r) => r.line === 0), "a wide head's actions wrap");
    }
  }
  console.log("ok: in a narrow pane the Tasks head's actions wrap below its title, labels whole");
} else if (section === "svgtext") {
  // #1168: the icons' outline (the bare `svg` rule's stroke) never reaches text in an SVG.
  assert.equal(declsOf(".pg-svg text").stroke, "none");
  assert.equal(declsOf("svg text").stroke, "none");
  assert.equal(declsOf("svg").stroke, "currentColor", "the icons keep their outline");
  // No rule outlines text: a rule whose subject is a text element leaves stroke unset or none.
  for (const [sel, decls] of rules) {
    const subject = sel.split(/[\s>]+/).pop();
    if (/^text\b/.test(subject) && "stroke" in decls) assert.equal(decls.stroke, "none", sel);
  }
  console.log("ok: text in an inline svg has no outline");
} else {
  throw new Error(`unknown section ${section}`);
}
