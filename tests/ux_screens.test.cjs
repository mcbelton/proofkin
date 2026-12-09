// What the UX check (#1395, e2e/) found on the conversation and the Tasks pane, held here
// without a browser. `text` reads ui/app.css: no rule draws text under 12 px. `names` renders a
// running plan's card (planNode in ui/app/) in a small fake page and applies ui/app.css's rules
// to it: each step's and peer's name (draft-login-form, builder-one:app) sits whole in one
// text, in an element that doesn't wrap, never cut off with an ellipsis, in its chips, its
// steps' titles, what they wait for and their progress. tests/ui.rs runs this with node.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const { loadApp, statement } = require("./app-loader.cjs");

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

function textSizes() {
  const small = [];
  for (const [selector, decls] of rules) {
    for (const [prop, value] of Object.entries(decls)) {
      if (prop !== "font-size" && prop !== "font") continue;
      if (/\b(?:x-small|xx-small|smaller)\b/.test(value) || (prop === "font-size" && value === "small")) {
        small.push(`${selector} { ${prop}: ${value} }`);
      }
      for (const [, n] of value.matchAll(/(?:^|\s)([\d.]+)px\b/g)) {
        if (Number(n) < 12) small.push(`${selector} { ${prop}: ${value} }`);
      }
    }
  }
  assert.deepEqual(small, [], "text under 12 px");
}

// A fake page: elements with classes and a parent, texts as nodes of their own.
class Node {
  constructor(tag, text = null) {
    this.tag = tag;
    this.text = text;
    this.children = [];
    this.attrs = {};
    this.style = {};
    this.className = "";
    this.parent = null;
  }
  set textContent(text) { this.children = [new Node(null, String(text))]; this.children[0].parent = this; }
  get textContent() { return this.text ?? this.children.map((c) => c.textContent).join(""); }
  append(...kids) { for (const k of kids) { k.parent = this; this.children.push(k); } }
  setAttribute(name, value) { this.attrs[name] = value; }
  addEventListener() {}
}

// A tiny selector matcher: compound selectors (tag, classes) with descendant and `>` combinators.
const classesOf = (n) => (n.className ?? "").split(" ").filter(Boolean);
const matchesCompound = (n, compound) => {
  const m = compound.match(/^([a-z]*)((?:\.[\w-]+)*)$/);
  if (!m || (!m[1] && !m[2])) return false;
  if (m[1] && m[1] !== n.tag) return false;
  return m[2].split(".").filter(Boolean).every((c) => classesOf(n).includes(c));
};
const matches = (n, selector) => {
  if (/[[\]@+~*#:]/.test(selector)) return false;
  const parts = selector.replace(/\s*>\s*/g, " > ").split(/\s+/);
  const walk = (el, i) => {
    if (!el || !el.tag || !matchesCompound(el, parts[i])) return false;
    if (i === 0) return true;
    if (parts[i - 1] === ">") return walk(el.parent, i - 2);
    for (let up = el.parent; up; up = up.parent) if (walk(up, i - 1)) return true;
    return false;
  };
  return walk(n, parts.length - 1);
};
const specificity = (s) => (s.match(/\.[\w-]+/g) ?? []).length * 10 + (s.match(/(^|[\s>])[a-z]+/g) ?? []).length;
const style = (n) => Object.assign({}, ...rules.map((r, i) => [r, i]).filter(([[s]]) => matches(n, s))
  .sort(([[a], i], [[b], j]) => specificity(a) - specificity(b) || i - j).map(([[, d]]) => d));
const inherited = (n, prop) => {
  for (let up = n; up; up = up.parent) if (up.tag && style(up)[prop]) return style(up)[prop];
  return "normal";
};
const where = (n) => {
  const path = [];
  for (let up = n; up; up = up.parent) if (up.tag) path.unshift(`${up.tag}${classesOf(up).map((c) => `.${c}`).join("")}`);
  return path.join(" > ");
};

function names() {
  const { planNode } = Object.assign(
    loadApp({}, statement("const STATUS_TEXT ="), statement("const WAITING_ON ="), statement("const MOVE_WAITING_PHASES ="),
      "const openRounds = new Set();"), {
      Node,
      state: { tasks: [], runs: [] }, openPlans: new Map(), pauseRequests: new Map(),
      document: { createElement: (tag) => new Node(tag), createTextNode: (text) => new Node(null, text) },
      stamp: (ms) => `at ${ms}`, duration: () => "1 h", providerLabel: () => "Copilot",
      promptNode: () => null, reviewText: () => "",
      resumeOffer: () => ({}), resumeCardLine: () => null, ICONS: {}, icon: () => null,
      planResumeParts: () => ({ actions: [], line: null }),
      externalLink: (href, text) => { const a = new Node("a"); a.textContent = text; return a; },
      renderMarkdown: (text) => new Node("markdown", text),
    });
  // The UX check's running plan (e2e/agent/seed.mjs): hyphenated names, one done, two running,
  // the rest waiting for them.
  const step = (id, name, target, status, more = {}) => ({
    id, step: name, plan: 1, provider: "copilot", target, status, started_ms: 1, ...more,
  });
  const card = planNode(1, [
    step(1, "draft-login-form", "builder-one:app", "done", { finished_ms: 2 }),
    step(2, "add-session-store", "builder-two:web", "running",
      { progress: { phase: "checking", text: "Running test on builder-two (2 of 3 checks passed)" } }),
    step(3, "wire-passkey-sign-in", "builder-one:app", "running", { after: ["draft-login-form"],
      progress: { phase: "running", text: "Writing the passkey ceremony for sign-in" } }),
    step(4, "update-account-menu-provider-name", "review-bot-3:app", "waiting", { after: ["draft-login-form"] }),
    step(5, "write-release-notes", "builder-two:web", "waiting", { after: ["add-session-store", "wire-passkey-sign-in"] }),
  ]);
  const texts = [];
  const walk = (n) => (n.tag === null ? texts.push(n) : n.children.forEach(walk));
  walk(card);
  const seen = new Set();
  for (const node of texts) {
    for (const [word] of node.text.matchAll(/\S{2,48}/g)) {
      if (!/\S-\S/.test(word)) continue;
      seen.add(word.replace(/[,.:]$/, ""));
      const el = node.parent;
      assert.equal(node.text.trim(), word, `${word} is a text of its own, not inside "${node.text}" (${where(el)})`);
      assert.equal(inherited(el, "white-space"), "nowrap", `${word} never wraps at its hyphens (${where(el)})`);
      for (let up = el; up; up = up.parent) {
        const s = style(up);
        assert.ok(!(s.overflow === "hidden" || s["text-overflow"] === "ellipsis"),
          `${word} is never cut off: ${where(up)} hides what overflows it`);
      }
    }
  }
  for (const name of ["draft-login-form", "update-account-menu-provider-name", "wire-passkey-sign-in",
    "review-bot-3:app", "builder-two", "sign-in"]) {
    assert.ok(seen.has(name), `the card shows ${name}: ${[...seen].join(", ")}`);
  }
}

if (section === "text") textSizes();
else if (section === "names") names();
else assert.fail(`say which section to run: text, names (not ${section})`);
console.log(`ok: ${section}`);
