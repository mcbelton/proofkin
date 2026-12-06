// Rows pairing wrapping text with an action (#1116): buttons never break inside a word, and
// the action keeps its size while the text takes the rest. `stylesheet` checks ui/app.css's
// rules; `narrow` lays out the allowed host row of Settings › Remote access in a fake page: a
// small flex-row model fed by the stylesheet's own declarations, at a 317 px sidebar's width.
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

// Text: every character 7 px wide; 1ch is 7 px.
const CH = 7;
const px = (v) => v.endsWith("ch") ? parseFloat(v) * CH : parseFloat(v) || 0;
const words = (text) => text.split(" ");
const anywhere = (n) => inherited(n, "overflow-wrap") === "anywhere";
const minContent = (n) => anywhere(n) ? CH : Math.max(...words(n.text).map((w) => w.length * CH));
const maxContent = (n) => n.text.length * CH;
const lines = (n, width) => {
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
  const border = style(n).border ? 2 : 0;
  return 2 * (p[1] ?? p[0]) + border;
};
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
  const gap = px(s.gap ?? "0");
  const items = children.map((n) => {
    const [grow, shrink, basis] = flexOf(n);
    const pad = padding(n);
    const min = style(n)["min-width"] === "0" ? 0 : minContent(n) + pad;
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
