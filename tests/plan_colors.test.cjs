// Cases for a plan's colors as it is typed (ui/plan-colors.js), in three sections that
// tests/ui.rs runs with node, one test each (all of them without an argument):
// - layer: the layer behind the text box shows the text colored part by part, in the box's
//   place, font, padding and scrolling, with the plan check's problems on their lines,
//   said at the caret and in the tooltip;
// - contrast: the colors are the theme's and meet WCAG AA in the light and dark themes, and
//   what is wrong is underlined too;
// - fallback: without the script, or when the layer fails, the plain text box shows;
// - meanings: what a part means is said at the caret and in the tooltip (issue #926).
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(__dirname, "..", "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const PLAN_TEXT = read("plan-text.js");
const PLAN_COLORS = read("plan-colors.js");

// ---------- a fake page: what plan-colors.js uses of the DOM ----------
class Node {
  constructor() {
    this.parentNode = null;
  }
}

class Text extends Node {
  constructor(data) {
    super();
    this.data = String(data);
  }
  get textContent() {
    return this.data;
  }
}

class Element extends Node {
  constructor(tag) {
    super();
    this.localName = tag;
    this.childNodes = [];
    this.attrs = new Map();
    this.listeners = {};
    this.style = {};
    this.hidden = false;
    this.className = "";
    this.id = "";
    this.rects = [];
    this.scrollTop = 0;
    this.scrollLeft = 0;
  }
  get classList() {
    const names = () => new Set(this.className.split(/\s+/).filter(Boolean));
    return {
      add: (...c) => { this.className = [...names(), ...c].filter((n, i, all) => all.indexOf(n) === i).join(" "); },
      remove: (...c) => { this.className = [...names()].filter((n) => !c.includes(n)).join(" "); },
      contains: (c) => names().has(c),
    };
  }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  getAttribute(k) { return this.attrs.has(k) ? this.attrs.get(k) : null; }
  removeAttribute(k) { this.attrs.delete(k); }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(v) { this.replaceChildren(new Text(v)); }
  append(...nodes) {
    for (const n of nodes) n.parentNode = this;
    this.childNodes.push(...nodes);
  }
  replaceChildren(...nodes) {
    this.childNodes = [];
    this.append(...nodes);
  }
  before(n) {
    const siblings = this.parentNode.childNodes;
    siblings.splice(siblings.indexOf(this), 0, n);
    n.parentNode = this.parentNode;
  }
  after(n) {
    const siblings = this.parentNode.childNodes;
    siblings.splice(siblings.indexOf(this) + 1, 0, n);
    n.parentNode = this.parentNode;
  }
  addEventListener(type, f) { (this.listeners[type] ??= []).push(f); }
  fire(type, props = {}) { for (const f of this.listeners[type] ?? []) f({ type, target: this, ...props }); }
  getClientRects() { return this.hidden ? [] : this.rects; }
  get spans() { return this.childNodes.filter((n) => n instanceof Element); }
}

// A text box: its text through a value accessor, as a browser's textarea has.
class TextArea extends Element {
  constructor(id) {
    super("textarea");
    this.id = id;
    this.stored = "";
    this.selectionStart = 0;
    this.rects = [{ left: 10, top: 20, right: 410, bottom: 220 }];
    Object.assign(this, { offsetLeft: 10, offsetTop: 20, offsetWidth: 400, offsetHeight: 200, clientWidth: 383, clientHeight: 198 });
    this.computed = {
      fontFamily: "ui-monospace", fontSize: "13px", lineHeight: "22.1px", whiteSpace: "pre-wrap",
      overflowWrap: "break-word", tabSize: "2", paddingTop: "12px", paddingRight: "12px",
      paddingBottom: "12px", paddingLeft: "12px", borderTopWidth: "1px", borderRightWidth: "1px",
      borderBottomWidth: "1px", borderLeftWidth: "1px", borderTopLeftRadius: "6px",
    };
  }
  get value() { return this.stored; }
  set value(v) { this.stored = String(v); }
}

/// A page with a plan text box in a row, with plan-colors.js loaded (and plan-text.js
/// unless `planText` is false or given).
function page({ planText = true, computed = null } = {}) {
  const observers = [];
  const warned = [];
  const document = {
    activeElement: null,
    createElement: (tag) => new Element(tag),
    createTextNode: (data) => new Text(data),
  };
  const context = vm.createContext({
    document,
    getComputedStyle: computed ?? ((el) => new Proxy(el.computed, { get: (o, k) => o[k] ?? "" })),
    ResizeObserver: class {
      constructor(callback) {
        this.callback = callback;
        this.targets = [];
        observers.push(this);
      }
      observe(target) { this.targets.push(target); }
    },
    console: { warn: (...args) => warned.push(args.join(" ")) },
  });
  if (planText === true) vm.runInContext(PLAN_TEXT, context);
  else if (planText) context.planText = planText;
  const colors = vm.runInContext(`${PLAN_COLORS}\n;planColors`, context);
  const row = new Element("div");
  row.className = "input-row";
  const input = new TextArea("composer-input");
  input.setAttribute("aria-describedby", "composer-hint");
  row.append(input);
  const resize = () => observers.forEach((o) => o.callback([]));
  const tokens = planText === true ? vm.runInContext("planText", context) : null;
  return { colors, document, row, input, observers, warned, resize, planText: tokens };
}

/// The layer's text as {class:text} pieces (plain text as it is).
const painted = (layer) => layer.childNodes.map((n) => (n instanceof Element ? `{${n.className}:${n.textContent}}` : n.textContent)).join("");

const PLAN = [
  "track: #12",
  "claim: C-1 It works",
  "// who does what",
  "fix @alice:app verify=test claims=C-1 Fix #7",
  "ok after fix approve @me verfy=x Check it",
].join("\n");

function layerCases() {
  const { colors, document, row, input, observers, resize, planText } = page();
  input.value = PLAN;
  colors.on(input, true);
  const [layer, box, note] = row.childNodes;
  assert.equal(box, input, "the layer goes before the text box, the note after it");
  assert.equal(layer.className, "pc-layer");
  assert.equal(layer.getAttribute("aria-hidden"), "true", "screen readers read the text box, not the layer");
  assert.equal(layer.hidden, false);
  assert.ok(input.classList.contains("pc-input"), "the box's own text gives way to the layer's");
  assert.ok(row.classList.contains("pc-host"), "the layer is placed in the box's parent");
  assert.equal(layer.textContent, `${PLAN} `, "the layer holds the box's text, with a last line box");

  // Each part in its color; what to do in the text's own.
  assert.equal(painted(layer), [
    "{pc-header:track:} {pc-issue:#12}",
    "{pc-header:claim:} {pc-claim:C-1} It works",
    "{pc-comment:// who does what}",
    "{pc-step:fix} {pc-target:@alice:app} {pc-option:verify=}test {pc-option:claims=}{pc-claim-ref:C-1} Fix {pc-issue:#7}",
    "{pc-step:ok} {pc-keyword:after} {pc-step-ref:fix} {pc-kind:approve} {pc-target:@me} {pc-option pc-unknown:verfy=}{pc-unknown:x} Check it ",
  ].join("\n"));
  // Every part the tokenizer finds, but text and values, has a color.
  const types = new Set(planText.tokenize([PLAN, "a @x using claude Do", "s @workiq apply=fix Do"].join("\n")).map((t) => t.type));
  for (const type of types) assert.ok(colors.COLORED.includes(type) || ["text", "value"].includes(type), `${type} has a color`);

  // In the box's place, its size, font, padding and wrapping; a scrollbar keeps its width.
  assert.deepEqual(
    [layer.style.left, layer.style.top, layer.style.width, layer.style.height],
    ["10px", "20px", "400px", "200px"],
  );
  for (const p of ["fontFamily", "fontSize", "lineHeight", "whiteSpace", "overflowWrap", "tabSize", "paddingTop", "paddingLeft", "borderLeftWidth", "borderTopLeftRadius"]) {
    assert.equal(layer.style[p], input.computed[p], p);
  }
  assert.equal(layer.style.paddingRight, "27px", "12px of padding and the 15px scrollbar");
  assert.equal(layer.style.paddingBottom, "12px");

  // It scrolls and resizes with the box, and follows its text however it changes.
  input.scrollTop = 48;
  input.scrollLeft = 3;
  input.fire("scroll");
  assert.deepEqual([layer.scrollTop, layer.scrollLeft], [48, 3]);
  assert.ok(observers.some((o) => o.targets.includes(input)), "the layer watches the box's size");
  Object.assign(input, { offsetWidth: 600, clientWidth: 598 });
  resize();
  assert.deepEqual([layer.style.width, layer.style.paddingRight], ["600px", "12px"]);
  input.value = "a @x Do";
  assert.equal(painted(layer), "{pc-step:a} {pc-target:@x} Do ", "the script's changes are drawn too");
  input.stored = "b @y Go";
  input.fire("input");
  assert.equal(painted(layer), "{pc-step:b} {pc-target:@y} Go ", "typing is drawn");
  input.value = PLAN;

  // The plan check's problems, underlined on their lines: the step, claim, line or header
  // they are about; one about no line marks none.
  const problems = [
    { step: "fix", error: true, message: "peer alice is not connected" },
    { step: null, claim: "C-1", error: false, message: "no step proves C-1" },
    { step: null, error: true, message: "the plan has no steps" },
  ];
  colors.checked(input, PLAN, problems);
  assert.equal(painted(layer).split("\n")[1], "{pc-header pc-warning:claim:}{pc-warning: }{pc-claim pc-warning:C-1}{pc-warning: It works}");
  assert.match(painted(layer).split("\n")[3], /^\{pc-step pc-error:fix\}\{pc-error: \}\{pc-target pc-error:@alice:app\}/);
  assert.equal(painted(layer).split("\n")[0], "{pc-header:track:} {pc-issue:#12}");

  // What is wrong at the caret is said under the box while it has the focus, and the box
  // points at it for screen readers.
  assert.equal(note.id, "composer-input-note");
  assert.equal(note.getAttribute("role"), "status");
  assert.equal(input.getAttribute("aria-describedby"), "composer-hint composer-input-note composer-input-meaning");
  const fixLine = PLAN.indexOf("fix @");
  document.activeElement = input;
  input.selectionStart = fixLine + 2;
  input.fire("keyup");
  assert.equal(note.textContent, "Error: peer alice is not connected");
  input.selectionStart = PLAN.indexOf("verfy=") + 2;
  input.fire("click");
  assert.equal(note.textContent, "Warning: verfy= isn't an option a step takes, so the step's text (what to do) starts here");
  input.selectionStart = 2;
  input.fire("keyup");
  assert.equal(note.textContent, "", "nothing is said where nothing is wrong");
  input.selectionStart = fixLine;
  input.fire("focus");
  document.activeElement = null;
  input.fire("blur");
  assert.equal(note.textContent, "", "nothing is said once the box loses the focus");

  // Hovering a problem shows what the part means and the problem as the box's tooltip.
  const marked = layer.spans.find((s) => s.className === "pc-step pc-error");
  marked.rects = [{ left: 22, top: 90, right: 40, bottom: 110 }];
  input.fire("mousemove", { clientX: 30, clientY: 100 });
  assert.equal(input.getAttribute("title"), "the step's name: other steps name it in after and apply=\nError: peer alice is not connected");
  input.fire("mousemove", { clientX: 300, clientY: 30 });
  assert.equal(input.getAttribute("title"), null);

  // Hidden with the box (the plan editor's Builder view, or a closed dialog).
  input.hidden = true;
  resize();
  assert.equal(layer.hidden, true);
  assert.equal(note.hidden, true);
  input.hidden = false;
  resize();
  assert.equal(layer.hidden, false);

  // Off (the composer outside Plan mode): the box shows its own text, as it did.
  colors.on(input, false);
  assert.ok(!input.classList.contains("pc-input"));
  assert.equal(layer.hidden, true);
  assert.equal(input.getAttribute("aria-describedby"), "composer-hint");
  colors.on(input, true);
  assert.ok(input.classList.contains("pc-input"));
  assert.equal(row.childNodes.length, 4, "turned on again, it keeps its one layer");

  // A step name or claim id the parser refuses is underlined and says why.
  const refused = (text) => Array.from(colors.partMarks(text, planText.tokenize(text)).map((m) => `${m.kind}/${m.level}: ${m.message}`));
  assert.deepEqual(refused("now @x Do"), ['invalid/error: "now" is reserved: choose another step name']);
  assert.deepEqual(refused("claim: .c It holds"), ["invalid/error: \".c\" can't be a claim id: use letters, digits, '-', '_' or '.'"]);
  assert.deepEqual(refused("a @x Do"), []);

  // Problems on their lines: by step, claim, parse error line, the step or claim the
  // message names, or the header; followed to where their line is now.
  const lineOf = (text, problems, checked) => Array.from(colors.problemMarks(text, problems, checked).map((m) => `${text.slice(m.from, m.to)} | ${m.level}: ${m.message}`));
  const plan = "model: gpt-5\n  \nclaim: C-1 Works\na @x Do\n  more\nb after a @y Go";
  assert.deepEqual(lineOf(plan, [
    { step: null, error: true, message: "line 4: bad thing\nline 6: worse thing" },
    { step: null, error: true, message: "step 'b' depends on unknown step 'z'" },
    { step: null, error: true, message: "claim 'C-1' is defined twice" },
    { step: null, error: true, message: "model: needs all model steps to use the same provider" },
    { step: "a", error: false, message: "the folder has no check test" },
    { step: null, error: true, message: "line 2: an empty line has nothing to mark" },
    { step: "gone", error: true, message: "a step no longer in the plan" },
  ]), [
    "a @x Do | error: bad thing",
    "b after a @y Go | error: worse thing",
    "b after a @y Go | error: step 'b' depends on unknown step 'z'",
    "claim: C-1 Works | error: claim 'C-1' is defined twice",
    "model: gpt-5 | error: model: needs all model steps to use the same provider",
    "a @x Do | warning: the folder has no check test",
  ]);
  // Typed since the check: a parse error follows its line, and leaves a line that changed.
  const now = `// new\n${plan.replace("b after a @y Go", "b after a @y Went")}`;
  assert.deepEqual(lineOf(now, [{ step: null, error: true, message: "line 4: bad thing\nline 6: worse thing" }], plan), ["a @x Do | error: bad thing"]);
  // The pieces cover the text, in order, each part's and mark's classes on it.
  const text = "a @x verfy=1 Do";
  const tokens = planText.tokenize(text);
  const pieces = colors.segments(text, tokens, colors.partMarks(text, tokens));
  assert.equal(pieces.map((s) => text.slice(s.from, s.to)).join(""), text);
  assert.deepEqual(Array.from(pieces, (s) => s.cls), ["pc-step", "", "pc-target", "", "pc-option pc-unknown", "pc-unknown", ""]);
  return "layer";
}

function contrastCases() {
  const { colors } = page();
  const css = read("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  const declarations = (body) => Object.fromEntries([...body.matchAll(/([a-z-][\w-]*)\s*:\s*([^;{}]+)/gi)].map(([, k, v]) => [k, v.trim()]));
  const rules = [...css.matchAll(/([^{}]+)\{((?:[^{}]|\{[^{}]*\})*)\}/g)].map(([, sel, body]) => ({ sel: sel.trim(), body }));
  const bySelector = new Map();
  for (const { sel, body } of rules.filter((r) => !r.sel.startsWith("@"))) {
    for (const s of sel.split(",").map((x) => x.trim())) bySelector.set(s, { ...bySelector.get(s), ...declarations(body) });
  }
  const rule = (sel) => bySelector.get(sel) ?? {};
  const light = rule(":root");
  const dark = { ...light, ...rule(':root[data-theme="dark"]') };
  const media = rules.find((r) => r.sel === "@media (prefers-color-scheme: dark)");
  const auto = { ...light, ...declarations(/:root:not\(\[data-theme\]\)\s*\{([^}]*)\}/.exec(media.body)[1]) };
  const themes = { light, dark, "dark by the system": auto };
  const hex = (value, tokens) => {
    let v = value;
    for (let i = 0; i < 5 && v?.startsWith("var("); i++) v = tokens[v.slice(4, -1)];
    assert.match(v ?? "", /^#[0-9a-f]{6}$/i, `${value} is a theme color`);
    return v.slice(1).match(/../g).map((c) => parseInt(c, 16) / 255);
  };
  const luminance = (rgb) => rgb.map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
    .reduce((sum, c, i) => sum + c * [0.2126, 0.7152, 0.0722][i], 0);
  const ratio = (fg, bg, tokens) => {
    const [a, b] = [luminance(hex(fg, tokens)), luminance(hex(bg, tokens))];
    return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  };
  const meets = (what, fg, bg, minimum) => {
    assert.match(fg ?? "", /^var\(--[a-z-]+\)$/, `${what} takes its color from the theme`);
    for (const [theme, tokens] of Object.entries(themes)) {
      const r = ratio(fg, bg, tokens);
      assert.ok(r >= minimum, `${theme}: ${what} is ${fg} on ${bg}: ${r.toFixed(2)}:1, needs ${minimum}:1`);
    }
  };

  const layer = rule(".pc-layer");
  assert.equal(layer.background, "var(--surface)", "the layer is the text box's own background");
  assert.equal(rule("select, input[type=\"text\"], input[type=\"number\"], textarea").background ?? rule("textarea").background, "var(--surface)");
  meets("the plan's text", layer.color, layer.background, 4.5);
  let checked = 1;
  for (const type of colors.COLORED) {
    const r = rule(`.pc-layer .pc-${type}`);
    meets(`a plan's ${type}`, r.color, layer.background, 4.5);
    // Color only: a weight or slant would change the letters' widths, and the caret's place.
    for (const p of ["font", "font-weight", "font-style", "font-size", "letter-spacing"]) assert.ok(!(p in r), `.pc-${type} sets ${p}`);
    checked++;
  }
  // What is wrong is underlined, not colored alone; an error looks unlike a warning.
  const styles = new Map();
  for (const mark of colors.MARKS) {
    const r = rule(`.pc-layer .pc-${mark}`);
    assert.equal(r["text-decoration-line"], "underline", `.pc-${mark} is underlined`);
    meets(`the ${mark} underline`, r["text-decoration-color"], layer.background, 3);
    assert.ok(!("color" in r), `.pc-${mark} keeps its part's color`);
    styles.set(mark, r["text-decoration-style"]);
    checked++;
  }
  assert.equal(styles.get("error"), styles.get("invalid"));
  assert.equal(styles.get("warning"), styles.get("unknown"));
  assert.notEqual(styles.get("error"), styles.get("warning"), "errors and warnings differ in more than color");
  // What is said at the caret, on the composer's and the editor's backgrounds.
  for (const bg of ["var(--surface)", "var(--bg)"]) meets("the note at the caret", rule(".pc-note").color, bg, 4.5);
  for (const bg of ["var(--surface)", "var(--bg)"]) meets("the meaning at the caret", rule(".pc-meaning").color, bg, 4.5);
  // The caret and the placeholder stay visible over the transparent text.
  const box = rule("textarea.pc-input");
  meets("the caret", box["caret-color"], layer.background, 3);
  meets("the placeholder", rule("textarea.pc-input::placeholder").color, layer.background, 4.5);
  assert.equal(rule("textarea.pc-input::placeholder").opacity, "1");
  return `contrast (${checked} colors and marks, in ${Object.keys(themes).length} themes)`;
}

function fallbackCases() {
  const css = read("app.css").replace(/\/\*[\s\S]*?\*\//g, "");
  // Only the script's class turns the box's text transparent, and forced colors (which
  // repaint all text) get the plain box.
  const transparent = [...css.matchAll(/([^{}]+)\{[^{}]*(?<![\w-])color:\s*transparent/g)].map((m) => m[1].trim());
  assert.ok(transparent.length >= 1);
  for (const sel of transparent) assert.match(sel, /^textarea\.pc-input\b/, `${sel} hides text without the layer`);
  const forced = /@media \(forced-colors: active\) \{\s*\.pc-layer \{ display: none; \}\s*textarea\.pc-input \{ color: CanvasText; background: Canvas; \}/;
  assert.match(css, forced);
  // The page's text boxes are plain until the script colors them.
  const html = read("index.html");
  for (const id of ["composer-input", "plan-editor-text"]) {
    const tag = new RegExp(`<textarea id="${id}"[^>]*>`).exec(html)[0];
    assert.ok(!tag.includes("pc-"), tag);
  }
  assert.ok(!html.includes("pc-layer"));
  assert.ok(html.indexOf('<script src="/plan-text.js') < html.indexOf('<script src="/plan-colors.js'), "plan-colors.js loads after the tokenizer");
  // app.js reaches the colors only when the script loaded.
  const { app } = require("./app-loader.cjs");
  const guard = 'return typeof planColors === "undefined" ? null : planColors;';
  assert.ok(app.includes(guard));
  assert.equal(app.match(/\bplanColors\b/g).length, 2, "app.js names planColors only in planLayer, which checks that it loaded");
  for (const call of app.match(/(?<!function )planLayer\(\)\S*/g)) assert.match(call, /^planLayer\(\)\?\./, call);
  let cases = 0;

  // Without the tokenizer, nothing changes: the box stays plain.
  {
    const { colors, row, input } = page({ planText: false });
    input.value = "a @x Do";
    colors.on(input, true);
    colors.checked(input, input.value, []);
    assert.deepEqual(row.childNodes, [input]);
    assert.ok(!input.classList.contains("pc-input"));
    cases++;
  }
  // A layer that fails to draw leaves the box plain, and it still takes typing.
  {
    const broken = { tokenize: () => { throw new Error("no parts"); }, GRAMMAR: { headers: [], reserved: [] } };
    const { colors, row, input, warned } = page({ planText: broken });
    input.value = "a @x Do";
    colors.on(input, true);
    const [layer, , note] = row.childNodes;
    assert.ok(!input.classList.contains("pc-input"), "the box's text stays visible");
    assert.equal(layer.hidden, true);
    assert.equal(note.hidden, true);
    assert.equal(input.getAttribute("aria-describedby"), "composer-hint", "the box keeps its own description");
    assert.match(warned.join("\n"), /no parts/);
    input.value = "a @x Do it";
    input.fire("input");
    colors.checked(input, input.value, [{ step: "a", error: true, message: "x" }]);
    colors.on(input, true);
    assert.equal(input.value, "a @x Do it");
    assert.ok(!input.classList.contains("pc-input"));
    cases++;
  }
  // A layer that worked, then fails, gives the box back its own text.
  {
    const { colors, row, input, planText } = page();
    input.setAttribute("title", "Plan");
    input.value = "a @x Do";
    colors.on(input, true);
    assert.ok(input.classList.contains("pc-input"));
    planText.tokenize = () => { throw new Error("broke"); };
    input.value = "a @x Do it";
    assert.ok(!input.classList.contains("pc-input"));
    assert.equal(row.childNodes[0].hidden, true);
    assert.equal(input.getAttribute("title"), "Plan", "the box keeps its own tooltip");
    assert.equal(input.getAttribute("aria-describedby"), "composer-hint");
    cases++;
  }
  // So does one that can't be placed.
  {
    const { colors, input } = page({ computed: () => { throw new Error("no style"); } });
    input.value = "a @x Do";
    colors.on(input, true);
    assert.ok(!input.classList.contains("pc-input"));
    cases++;
  }
  return `fallback (${cases} ways the colors can fail)`;
}

function meaningsCases() {
  const { colors, document, row, input, planText } = page();
  const plan = [
    "track: #12",
    "claim: C-1 It works",
    "fix @alice:app verify=test claims=C-1 Fix #7",
    "ok after fix approve @me Check it",
    "pr after ok pr @me:app draft=on Open it",
  ].join("\n");
  input.value = plan;
  colors.on(input, true);
  const [layer, , note, meaning] = row.childNodes;
  assert.equal(meaning.className, "pc-meaning");
  assert.equal(meaning.id, "composer-input-meaning");
  assert.equal(meaning.getAttribute("role"), null, "read with the box, not announced at each caret move");
  assert.equal(input.getAttribute("aria-describedby"), "composer-hint composer-input-note composer-input-meaning");

  // Focused, the caret's part is said under the box: in a part, or just after one.
  document.activeElement = input;
  input.fire("focus");
  const at = (pos) => {
    input.selectionStart = pos;
    input.fire("keyup");
    return meaning.textContent;
  };
  const means = planText.GRAMMAR.meanings;
  const of = (word, line = 0, from = 0) => {
    const start = plan.split("\n").slice(0, line).join("\n").length + (line ? 1 : 0);
    return start + plan.split("\n")[line].indexOf(word, from);
  };
  assert.equal(at(1), means.headers.track);
  assert.equal(at(of("#12") + 1), "the issue the run works on: its steps become sub-issues of it");
  assert.equal(at(of("C-1", 1)), "a claim's id: the steps that prove it name it in claims=C-1");
  assert.equal(at(of("fix", 2) + 3), "the step's name: other steps name it in after and apply=", "the part the caret ends");
  assert.equal(at(of("@alice", 2) + 2), "who runs it: peer alice's agent, in its folder app");
  assert.equal(at(of("verify=", 2) + 1), means.options.verify);
  assert.equal(at(of("C-1", 2)), "the claim this step proves: C-1, It works");
  assert.equal(at(of("#7", 2)), "an issue this text names");
  assert.equal(at(of("after", 3)), means.words.after);
  assert.equal(at(of("fix", 3) + 1), "a step this one waits for: fix");
  assert.equal(at(of("approve", 3) + 1), means.kinds.approve);
  assert.equal(at(of("@me", 3) + 1), "who signs it off: you, in this UI");
  assert.equal(at(of("pr @me", 4)), means.kinds.pr);
  assert.equal(at(of("@me", 4) + 1), "where the pull request is opened from: you, in its folder app");
  assert.equal(at(of("draft=", 4)), means.options.draft);
  assert.equal(at(of("Check", 3) + 2), "", "what to do means only itself");
  assert.equal(note.textContent, "", "the note keeps to what is wrong");

  // Without the focus, nothing is said.
  at(1);
  document.activeElement = null;
  input.fire("blur");
  assert.equal(meaning.textContent, "");

  // Hovering a part shows what it means; hovering a problem, its meaning and the problem.
  const span = (cls, text) => layer.spans.find((s) => s.className === cls && s.textContent === text);
  span("pc-kind", "approve").rects = [{ left: 50, top: 70, right: 100, bottom: 90 }];
  input.fire("mousemove", { clientX: 60, clientY: 80 });
  assert.equal(input.getAttribute("title"), means.kinds.approve);
  span("pc-option", "verify=").rects = [{ left: 120, top: 50, right: 180, bottom: 70 }];
  input.fire("mousemove", { clientX: 130, clientY: 60 });
  assert.equal(input.getAttribute("title"), means.options.verify);
  input.fire("mouseleave");
  assert.equal(input.getAttribute("title"), null);
  input.value = "fix @x verfy=1 Do";
  layer.spans.find((s) => s.className === "pc-option pc-unknown").rects = [{ left: 0, top: 0, right: 40, bottom: 20 }];
  input.fire("mousemove", { clientX: 10, clientY: 10 });
  assert.equal(input.getAttribute("title"), "Warning: verfy= isn't an option a step takes, so the step's text (what to do) starts here", "an unknown key says only what is wrong");

  // Off: the meaning goes, and the box no longer points at it.
  document.activeElement = input;
  at(1);
  assert.notEqual(meaning.textContent, "");
  colors.on(input, false);
  assert.equal(meaning.textContent, "");
  assert.equal(meaning.hidden, true);
  assert.equal(input.getAttribute("aria-describedby"), "composer-hint");
  return "meanings";
}

const sections = { layer: layerCases, contrast: contrastCases, fallback: fallbackCases, meanings: meaningsCases };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
const done = chosen.map((name) => {
  assert.ok(sections[name], `no section ${name}`);
  return sections[name]();
});
console.log(`ok: plan colors: ${done.join(", ")}`);
