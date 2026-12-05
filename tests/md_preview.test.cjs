// Cases for Write / Preview on the web UI's Markdown text boxes (ui/md-preview.js), in four
// sections that tests/ui.rs runs one by one (or all, with no argument):
// - boxes: the chat composer, a sign-off's note, the skill editor and the plan editor's
//   Describe tab each have the switch, and each preview is what the page shows later, run
//   through the page's own code (auditNote, openSkill, promptNode, the feed's bubble).
// - toggle: the switch is a toggle button whose aria-pressed says its state, the preview is
//   a region in the tab order, and both themes meet WCAG AA.
// - keys: Ctrl+Shift+P switches while the box or its preview has the focus, and nothing else.
// - keeps: switching keeps the text, the cursor and the scroll position.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const ui = path.join(path.dirname(__dirname), "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const app = read("app.js");
const tools = read("tools.js");
const eol = String.fromCharCode(10);
const fn = (source, name) => {
  const start = `function ${name}(`;
  const parts = source.split(start);
  assert.ok(parts.length > 1, `${name} is defined`);
  const head = parts[0].endsWith("async ") ? "async " : "";
  return head + start + parts[1].split(eol + "}")[0] + eol + "}";
};
const slice = (source, from, to) => {
  const at = source.indexOf(from);
  assert.ok(at >= 0 && source.indexOf(to, at) > at, `has ${from}`);
  return source.slice(at, source.indexOf(to, at));
};

// A small DOM: what el, mdEl, renderMarkdown and md-preview.js use.
class Node {
  constructor() {
    this.parentNode = null;
    this.childNodes = [];
  }
}
class Text extends Node {
  constructor(data) {
    super();
    this.data = String(data);
  }
  get textContent() { return this.data; }
}
class Element extends Node {
  constructor(tag) {
    super();
    this.tagName = tag.toUpperCase();
    this.attrs = new Map();
    this.listeners = new Map();
    this.className = "";
    this.style = {};
    this.hidden = false;
    this.scrollTop = 0;
    this.scrollLeft = 0;
    this.scrollHeight = 0;
    this.clientHeight = 0;
    this.offsetHeight = 0;
  }
  get id() { return this.attrs.get("id") ?? ""; }
  set id(value) { this.attrs.set("id", String(value)); }
  get classList() {
    const list = () => this.className.split(/\s+/).filter(Boolean);
    return {
      contains: (c) => list().includes(c),
      add: (c) => { if (!list().includes(c)) this.className = [...list(), c].join(" "); },
      toggle: (c, on) => { this.className = [...list().filter((x) => x !== c), ...(on ? [c] : [])].join(" "); },
    };
  }
  setAttribute(name, value) {
    if (name === "hidden") this.hidden = true;
    else if (name === "class") this.className = String(value);
    else this.attrs.set(name, String(value));
  }
  getAttribute(name) { return this.attrs.has(name) ? this.attrs.get(name) : null; }
  get children() { return this.childNodes.filter((n) => n instanceof Element); }
  get firstChild() { return this.childNodes[0] ?? null; }
  get lastChild() { return this.childNodes.at(-1) ?? null; }
  get textContent() { return this.childNodes.map((n) => n.textContent).join(""); }
  set textContent(text) {
    this.replaceChildren();
    if (text !== "") this.append(String(text));
  }
  insertAt(index, nodes) {
    for (const n of nodes.map((x) => (x instanceof Node ? x : new Text(x)))) {
      if (n.parentNode) n.parentNode.removeChild(n);
      n.parentNode = this;
      this.childNodes.splice(index++, 0, n);
    }
  }
  removeChild(node) {
    this.childNodes.splice(this.childNodes.indexOf(node), 1);
    node.parentNode = null;
  }
  append(...nodes) { this.insertAt(this.childNodes.length, nodes); }
  replaceChildren(...nodes) {
    for (const n of [...this.childNodes]) this.removeChild(n);
    this.append(...nodes);
  }
  replaceWith(...nodes) {
    const parent = this.parentNode;
    const at = parent.childNodes.indexOf(this);
    parent.removeChild(this);
    parent.insertAt(at, nodes);
  }
  addEventListener(type, listener) {
    if (!this.listeners.has(type)) this.listeners.set(type, []);
    this.listeners.get(type).push(listener);
  }
  fire(type, init = {}) {
    const event = {
      type, target: this, currentTarget: this, defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true; }, ...init,
    };
    for (const listener of this.listeners.get(type) ?? []) listener.call(this, event);
    return event;
  }
  focus(options) {
    this.ownerDocument.activeElement = this;
    this.focusedWith = options;
  }
  showModal() { this.open = true; }
}
// A textarea as a browser keeps it: hidden (display: none) it loses its scroll position,
// and the selection a browser may move; md-preview.js must give both back.
class TextArea extends Element {
  constructor() {
    super("textarea");
    this.text = "";
    this.selectionStart = 0;
    this.selectionEnd = 0;
    this.selectionDirection = "none";
    this.shown = true;
  }
  get value() { return this.text; }
  set value(v) {
    this.text = String(v);
    this.selectionStart = this.selectionEnd = this.text.length;
  }
  get hidden() { return !this.shown; }
  set hidden(on) {
    this.shown = !on;
    if (on) {
      this.scrollTop = 0;
      this.scrollLeft = 0;
      this.selectionStart = this.selectionEnd = this.text.length;
      this.selectionDirection = "none";
    }
  }
  setSelectionRange(start, end, direction = "none") {
    [this.selectionStart, this.selectionEnd, this.selectionDirection] = [start, end, direction];
  }
}

const walk = (node, test, found = []) => {
  if (test(node)) found.push(node);
  for (const child of node.childNodes) walk(child, test, found);
  return found;
};
const find = (node, test) => walk(node, test)[0];
/// A node's shape: its tags, classes, attributes and text, to compare two renderings.
const shape = (n) => n instanceof Text ? JSON.stringify(n.data)
  : `<${n.tagName.toLowerCase()}${n.className ? "." + n.className.split(/\s+/).join(".") : ""}`
    + [...n.attrs].filter(([k]) => k !== "id").sort().map(([k, v]) => ` ${k}=${JSON.stringify(v)}`).join("")
    + `${n.hidden ? " hidden" : ""}>${n.childNodes.map(shape).join("")}</>`;

/// The page's parts that hold the Markdown text boxes, with the page's scripts loaded in
/// their order (markdown.js, md-preview.js, then app.js's and tools.js's code under test).
function page({ approvals = [] } = {}) {
  const document = { activeElement: null, body: null };
  document.createElement = (tag) => Object.assign(tag === "textarea" ? new TextArea() : new Element(tag), { ownerDocument: document });
  document.createTextNode = (text) => new Text(text);
  const h = (tag, attrs = {}, ...children) => {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
    node.append(...children);
    return node;
  };
  document.body = h("body", {},
    h("form", { id: "composer" },
      h("div", { class: "input-row" },
        h("label", { for: "chat-input", class: "visually-hidden", id: "chat-label" }, "Message"),
        h("textarea", { id: "chat-input", rows: "2" }),
        h("button", { type: "submit", class: "btn primary" }, "Send"))),
    h("form", { id: "plan-describe" },
      h("div", { class: "field", id: "plan-draft-note-field" },
        h("label", { for: "plan-draft-note" }, "What should change?"), h("textarea", { id: "plan-draft-note" })),
      h("div", { class: "field" },
        h("label", { for: "plan-draft-goal" }, "What should the plan do?"), h("textarea", { id: "plan-draft-goal" }))),
    h("section", { id: "approvals-panel" }, h("span", { id: "approvals-count" }), h("ul", { id: "approvals-list" })),
    h("div", { id: "panel-skills" }),
    h("dialog", { id: "run-dialog" }, h("div", { id: "run-report" }), h("button", { id: "run-close" })));
  const $ = (selector) => find(document.body, (n) => n instanceof Element && `#${n.id}` === selector) ?? null;
  let served = null;
  const context = vm.createContext({
    Node, document, $, console,
    state: { approvals },
    api: async () => served,
    toast: (text) => { throw new Error(text); },
    runDialogFor: () => {},
    loadTools: async () => {},
    previewText: () => "Preview", openPreview: () => {}, approvalChanges: () => null,
    chatRefs: () => ({ mentions: new Map(), issues: null }),
  });
  vm.runInContext(read("markdown.js"), context, { filename: "markdown.js" });
  vm.runInContext(read("md-preview.js"), context, { filename: "md-preview.js" });
  vm.runInContext([
    fn(app, "el"), "const openAuditNotes = new Set();", "const expandedPrompts = new Set();",
    /const PROMPT_LINES = \d+;/.exec(app)[0], fn(app, "promptNode"), fn(app, "auditNote"),
    fn(app, "openSkill"), fn(app, "openTopic"), fn(app, "delegationErrorText"), fn(app, "renderApprovals"),
    fn(app, "markdownBoxes"), slice(tools, "let fieldSeq = 0;", "async function loadTools("), fn(tools, "buildSkillsPanel"),
  ].join(eol), context, { filename: "page" });
  const run = (code) => vm.runInContext(code, context);
  return {
    document, $, run, h,
    serve: (body) => { served = body; },
    ...run("({ mdPreview, markdownShown, renderMarkdown, markdownBoxes, renderApprovals, buildSkillsPanel, auditNote, openSkill, openTopic, promptNode })"),
  };
}

const SAMPLE = "**Ship** it now\n\n- run `fmt` first\n- then the tests\n\n```sh\nmake check\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |";
const approval = (id) => ({ id, title: `Release ${id}`, from: "boss", text: "Merge it?", changes: true });

/// Every Markdown text box on the page, with the page's own code that shows its text later.
function allBoxes(p) {
  p.markdownBoxes();
  p.renderApprovals();
  p.buildSkillsPanel();
  const approvalNote = find(p.$("#approvals-list"), (n) => n.className === "approval-note");
  const task = taskShown(p);
  return [
    {
      what: "the chat composer", input: p.$("#chat-input"), sample: SAMPLE,
      // A message in its bubble in the feed (feedNode shows it with markdownShown.chat;
      // tests/chat_markdown.test.cjs compares the two with what messages link).
      later: (text) => p.markdownShown.chat(text),
      frame: (preview) => {
        const msg = preview.firstChild;
        assert.equal(msg.className, "msg", "the chat preview is a message");
        assert.equal(msg.firstChild.className, "msg-body");
        return msg.firstChild.firstChild;
      },
    },
    {
      what: "a sign-off's note", input: approvalNote, sample: SAMPLE,
      later: (text) => p.auditNote({ ts_ms: 1, task_id: 2, approval_note: text }).childNodes[1],
    },
    {
      what: "the skill editor", input: p.$("#skill-text"),
      sample: "---\nname: house-style\ndescription: How we write\n---\n# House style\n\nUse **plain** words.",
      later: async (text) => {
        p.serve({ text });
        await p.openSkill("house-style");
        assert.equal(p.$("#run-report").childNodes.length, 1);
        return p.$("#run-report").firstChild;
      },
    },
    {
      what: "the Describe tab's goal", input: p.$("#plan-draft-goal"), sample: SAMPLE,
      later: (text) => task(1, text),
    },
    {
      what: "the Describe tab's note", input: p.$("#plan-draft-note"), sample: "Add a **review** by `#qa`.",
      later: (text) => task(2, text),
    },
  ];
}

/// A task's text as its card shows it, opened in full when it is long.
function taskShown(p) {
  return (id, prompt) => {
    p.run(`expandedPrompts.add(${id})`);
    const node = p.promptNode({ id, prompt });
    return node.className === "task-prompt-box" ? node.firstChild : node;
  };
}

async function boxCases() {
  const p = page({ approvals: [approval(7)] });
  const boxes = allBoxes(p);
  for (const box of boxes) {
    const { input, what } = box;
    assert.ok(input instanceof TextArea, `${what} is a text box`);
    const c = p.mdPreview.attach(input, { name: "again", shown: "chat" });
    assert.equal(p.mdPreview.attach(input, { name: "again", shown: "chat" }), c, `${what}: attached once`);
    // The box sits in its wrapper, in the box's place, under its switch.
    assert.equal(c.box.className, "md-box", what);
    assert.equal(input.parentNode, c.box, what);
    assert.deepEqual(c.box.children.map((n) => n.className), ["md-switch-bar", input.className, "md-preview"], what);
    assert.equal(c.box.firstChild.firstChild, c.toggle);
    assert.equal(p.mdPreview.boxOf(input), c.box);
    assert.equal(c.toggle.tagName, "BUTTON", what);
    assert.equal(c.toggle.getAttribute("type"), "button", `${what}: the switch never submits its form`);
    assert.equal(c.toggle.textContent, "Preview", what);
    assert.equal(c.toggle.getAttribute("aria-pressed"), "false", what);
    assert.equal(c.toggle.getAttribute("aria-controls"), c.preview.id, what);
    assert.ok(c.preview.hidden, `${what}: writing first`);
    // A label still names the box itself, not the switch.
    const label = find(p.document.body, (n) => n.tagName === "LABEL" && n.getAttribute("for") === input.id);
    assert.ok(label || input.getAttribute("aria-label"), `${what} keeps its name`);
    if (label) assert.ok(!walk(label, (n) => n === c.toggle).length, `${what}: the label holds no switch`);

    // Nothing written: the preview says so.
    input.value = "  ";
    c.toggle.fire("click");
    assert.equal(c.preview.textContent, "Nothing to preview yet: write something first.", what);
    assert.equal(c.preview.firstChild.className, "muted small md-preview-empty");
    c.toggle.fire("click");

    // Written: the preview is what the page shows later, as the page's own code shows it.
    input.value = box.sample;
    c.toggle.fire("click");
    assert.ok(c.previewing(), what);
    const shown = (box.frame ?? ((preview) => preview.firstChild))(c.preview);
    const later = await box.later(box.sample);
    assert.equal(shape(shown), shape(later), `${what}: the preview looks as the text will`);
    assert.ok(walk(shown, (n) => n.tagName === "STRONG").length, `${what}: rendered as Markdown`);
    assert.equal(input.value, box.sample, `${what}: the text is kept`);
    c.toggle.fire("click");
  }
  // The skill's preview leaves out its front matter, as View skill does.
  const skill = boxes[2];
  assert.ok(!p.mdPreview.attach(skill.input, {}).preview.textContent.includes("house-style"));
  // A sign-off's note shows in the audit log as markdownShown.note: Markdown in .md.
  assert.equal(shape(p.markdownShown.note("a **b**")), shape(p.run('mdEl("div", { class: "md" }, renderMarkdown("a **b**"))')));
  // A knowledge topic shows without its source mark, through markdownShown.topic.
  p.serve({ text: "<!-- source: workiq -->\n# Releases\n\nShip on **Fridays**." });
  await p.openTopic("releases");
  assert.equal(shape(p.$("#run-report").firstChild), shape(p.markdownShown.topic("<!-- x -->\n# Releases\n\nShip on **Fridays**.")));
  assert.ok(!p.$("#run-report").textContent.includes("source"));

  // The page shows these texts only through markdownShown, the previews' renderers; they
  // build with renderMarkdown (textContent only), the one renderer.
  for (const call of ["markdownShown.note(e.approval_note)", "markdownShown.skill(res.text)",
    "markdownShown.topic(res.text)", "markdownShown.task(t.prompt)"]) {
    assert.ok(app.includes(call), `app.js shows its text with ${call}`);
  }
  const md = read("md-preview.js");
  assert.doesNotMatch(md, /innerHTML|outerHTML|insertAdjacentHTML|document\.write|DOMParser/);
  for (const kind of Object.keys(p.markdownShown)) {
    assert.match(md, new RegExp(`^  ${kind}: \\(text(?:, refs)?\\) => .*renderMarkdown\\(`, "m"), `${kind} renders with renderMarkdown`);
  }
  // The chat preview's frame is the feed's: a message, its body, its bubble.
  assert.match(fn(app, "feedNode"), /el\("div", \{ class: `msg\$\{item\.self \? " self" : ""\}` \}[\s\S]*el\("div", \{ class: "msg-body" \}[\s\S]*markdownShown\.chat\(item\.text/);
  // The chat composer's switch comes and goes with it.
  assert.ok(fn(app, "updateComposer").includes("mdPreview.boxOf(chatInput).hidden = !chatting;"));
  assert.ok(fn(app, "init").includes("markdownBoxes();"));

  // The page loads md-preview.js after markdown.js, before the scripts that use it; the
  // Describe tab's labels name their boxes by for=, so the switch never takes the label.
  const html = read("index.html");
  const at = (script) => html.indexOf(`<script src="/${script}?v={{version}}" defer></script>`);
  assert.ok(at("markdown.js") >= 0 && at("markdown.js") < at("md-preview.js"));
  for (const later of ["app.js", "tools.js"]) assert.ok(at("md-preview.js") < at(later), later);
  for (const id of ["plan-draft-goal", "plan-draft-note"]) {
    assert.ok(html.includes(`<label for="${id}">`), id);
    assert.doesNotMatch(html, new RegExp(`<label class="field"[^>]*>\\s*<span>[^<]*</span>\\s*<textarea id="${id}"`), id);
  }
  return `boxes (${boxes.length} text boxes)`;
}

function toggleCases() {
  const p = page({ approvals: [approval(1), approval(2)] });
  allBoxes(p);
  const input = p.$("#chat-input");
  const c = p.mdPreview.attach(input, {});
  p.document.activeElement = null;
  // A real toggle button: its name stays, aria-pressed says whether the preview shows.
  assert.equal(c.toggle.getAttribute("aria-label"), "Preview your message");
  assert.ok(c.toggle.getAttribute("aria-label").startsWith(c.toggle.textContent), "its name starts with what it says");
  assert.equal(c.toggle.getAttribute("aria-keyshortcuts"), "Control+Shift+P");
  assert.match(c.toggle.getAttribute("title"), /Ctrl\+Shift\+P/);
  input.value = "Hello **you**";
  for (const on of [true, false, true, false]) {
    c.toggle.fire("click");
    assert.equal(c.toggle.getAttribute("aria-pressed"), String(on));
    assert.equal(c.previewing(), on);
    assert.equal(c.preview.hidden, !on);
    assert.equal(input.hidden, on, "one of the two shows, in the same place");
    assert.equal(c.toggle.textContent, "Preview", "the state is in aria-pressed, not in a changed name");
    assert.equal(p.document.activeElement, null, "a click leaves the focus on the switch");
  }
  c.show(true);
  assert.equal(c.toggle.getAttribute("aria-pressed"), "true");
  c.show(false);
  assert.equal(c.toggle.getAttribute("aria-pressed"), "false");
  // The preview is in the tab order, a named region the switch controls.
  assert.equal(c.preview.getAttribute("tabindex"), "0");
  assert.equal(c.preview.getAttribute("role"), "region");
  assert.equal(c.preview.getAttribute("aria-label"), "Preview of your message");
  assert.equal(c.preview.id, "chat-input-preview");
  // Every box's preview has its own id, also for boxes without one (the sign-off notes).
  const ids = walk(p.document.body, (n) => n.className === "md-preview").map((n) => n.id);
  assert.equal(ids.length, 6);
  assert.equal(new Set(ids).size, ids.length, ids.join());
  for (const toggle of walk(p.document.body, (n) => n.className === "btn small md-switch")) {
    assert.ok(ids.includes(toggle.getAttribute("aria-controls")));
    assert.ok(/^Preview /.test(toggle.getAttribute("aria-label")));
  }
  assert.deepEqual(walk(p.$("#approvals-list"), (n) => n.className === "md-preview").map((n) => n.getAttribute("aria-label")),
    ["Preview of the note for request 1", "Preview of the note for request 2"]);

  // WCAG AA in the light and dark themes (chosen and by the system).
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
  const color = (value) => /var\(--[a-z0-9-]+\)/.exec(value ?? "")?.[0];
  const hex = (value, tokens) => {
    let v = value;
    for (let i = 0; i < 5 && v?.startsWith("var("); i++) v = tokens[v.slice(4, -1)];
    assert.match(v ?? "", /^#[0-9a-f]{6}$/i, `${value} is a theme color`);
    return v.slice(1).match(/../g).map((x) => parseInt(x, 16) / 255);
  };
  const luminance = (rgb) => rgb.map((x) => (x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4))
    .reduce((sum, x, i) => sum + x * [0.2126, 0.7152, 0.0722][i], 0);
  let checked = 0;
  const meets = (what, fg, bg, minimum) => {
    assert.ok(fg && bg, `${what}: ${fg} on ${bg} come from the theme`);
    for (const [theme, tokens] of Object.entries(themes)) {
      const [a, b] = [luminance(hex(fg, tokens)), luminance(hex(bg, tokens))];
      const r = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
      assert.ok(r >= minimum, `${theme}: ${what} is ${fg} on ${bg}: ${r.toFixed(2)}:1, needs ${minimum}:1`);
    }
    checked++;
  };
  const btn = rule(".btn");
  meets("the switch, off", btn.color, btn.background, 4.5);
  const on = rule('.md-switch[aria-pressed="true"]');
  assert.deepEqual(rule('.md-switch[aria-pressed="true"]:hover'), on, "pressed, hovering changes nothing");
  meets("the switch, on", on.color, on.background, 4.5);
  meets("the switch's edge, on", on["border-color"], "var(--surface)", 3);
  // On differs from off in more than color: a thicker edge.
  assert.match(on["box-shadow"] ?? "", /inset 0 0 0 1px var\(--accent\)/);
  const preview = rule(".md-preview");
  assert.equal(preview.background, rule("textarea").background, "the preview is on the text box's background");
  meets("the preview's text", preview.color, preview.background, 4.5);
  meets("nothing to preview", rule(".muted").color, preview.background, 4.5);
  meets("the preview's focus ring", color(rule(".md-preview:focus-visible").outline), preview.background, 3);
  meets("a message in its bubble", preview.color, rule(".msg .bubble").background, 4.5);
  meets("code in the preview", preview.color, rule(".md code").background, 4.5);
  meets("a table's head in the preview", preview.color, rule(".md th").background, 4.5);
  for (const bg of [preview.background, rule(".msg .bubble").background]) meets("a folded section", rule(".md summary").color, bg, 4.5);
  // Windows' high contrast: pressed still shows.
  const forced = rules.find((r) => r.sel === "@media (forced-colors: active)" && r.body.includes(".md-switch"));
  assert.ok(forced, "the pressed switch shows in forced colors");
  assert.match(forced.body, /\.md-switch\[aria-pressed="true"\]\s*\{[^}]*background: Highlight;[^}]*color: HighlightText;/);
  // The preview takes the box's place and size, and scrolls on its own.
  assert.equal(preview["overflow"], "auto");
  assert.equal(rule(".input-row > .md-box").flex, "1");
  return `toggle (${checked} color pairs, in ${Object.keys(themes).length} themes)`;
}

function keyCases() {
  const p = page({ approvals: [approval(3)] });
  const boxes = allBoxes(p);
  let checked = 0;
  for (const { input, what } of boxes) {
    const c = p.mdPreview.attach(input, {});
    input.value = "Some **text**";
    input.focus();
    const press = (target, init) => target.fire("keydown", { key: "P", code: "KeyP", ctrlKey: true, shiftKey: true, altKey: false, metaKey: false, isComposing: false, ...init });
    // From the box: the preview, with the focus.
    let e = press(input);
    assert.ok(e.defaultPrevented, `${what}: the browser's own Ctrl+Shift+P doesn't run`);
    assert.ok(c.previewing(), what);
    assert.equal(c.toggle.getAttribute("aria-pressed"), "true", what);
    assert.equal(p.document.activeElement, c.preview, `${what}: the focus goes to the preview`);
    assert.equal(c.preview.focusedWith?.preventScroll, true, `${what}: the page doesn't jump`);
    // From the preview: back to writing, with the focus.
    e = press(c.preview, { key: "p" });
    assert.ok(e.defaultPrevented && !c.previewing(), what);
    assert.equal(c.toggle.getAttribute("aria-pressed"), "false", what);
    assert.equal(p.document.activeElement, input, `${what}: the focus goes back to the box`);
    // Another keyboard layout: the P key, whatever it types.
    press(input, { key: "з" });
    assert.ok(c.previewing(), `${what}: by the key's place`);
    press(c.preview, { key: "П", code: "KeyG" });
    assert.ok(c.previewing(), `${what}: another key doesn't switch`);
    press(c.preview);
    assert.ok(!c.previewing());
    // Other keys and combinations, and typing with an input method, don't switch.
    for (const other of [
      { shiftKey: false }, { ctrlKey: false }, { altKey: true }, { metaKey: true },
      { key: "O", code: "KeyO" }, { isComposing: true },
    ]) {
      for (const target of [input, c.preview]) {
        e = press(target, other);
        assert.ok(!e.defaultPrevented && !c.previewing(), `${what}: ${JSON.stringify(other)} doesn't switch`);
        checked++;
      }
    }
    // The shortcut works only in its own box.
    const others = boxes.filter((b) => b.input !== input).map((b) => p.mdPreview.attach(b.input, {}));
    press(input);
    assert.ok(c.previewing() && others.every((o) => !o.previewing()), `${what}: only its own box switches`);
    press(c.preview);
    checked += 2;
  }
  return `keys (${boxes.length} boxes, ${checked} presses)`;
}

function keepCases() {
  const p = page({ approvals: [approval(4)] });
  const boxes = allBoxes(p);
  const text = Array.from({ length: 40 }, (_, i) => `Line ${i} with **bold** and \`code\``).join("\n");
  for (const { input, what } of boxes) {
    const c = p.mdPreview.attach(input, {});
    input.value = text;
    Object.assign(input, { scrollHeight: 600, clientHeight: 100, offsetHeight: 104 });
    Object.assign(c.preview, { scrollHeight: 1100, clientHeight: 100 });
    for (const how of ["keys", "click"]) {
      input.focus();
      input.setSelectionRange(17, 42, "backward");
      input.scrollTop = 250;
      input.scrollLeft = 6;
      const toggle = (target) => how === "keys"
        ? target.fire("keydown", { key: "P", code: "KeyP", ctrlKey: true, shiftKey: true })
        : c.toggle.fire("click");
      toggle(input);
      assert.ok(c.previewing(), what);
      // The preview opens in the box's place and size, as far down as the box was.
      assert.equal(c.preview.style.height, "104px", `${what}: the box's height`);
      assert.equal(c.preview.scrollTop, 500, `${what}: half way down, as the box was`);
      toggle(c.preview);
      assert.ok(!c.previewing(), what);
      assert.equal(input.value, text, `${what}: the text is kept (${how})`);
      assert.deepEqual([input.selectionStart, input.selectionEnd, input.selectionDirection], [17, 42, "backward"],
        `${what}: the cursor and selection are kept (${how})`);
      assert.deepEqual([input.scrollTop, input.scrollLeft], [250, 6], `${what}: the scroll position is kept (${how})`);
      if (how === "keys") assert.equal(p.document.activeElement, input, what);
    }
    // A box that doesn't scroll opens its preview at the top.
    input.scrollTop = 0;
    Object.assign(input, { scrollHeight: 100, clientHeight: 100 });
    c.toggle.fire("click");
    assert.equal(c.preview.scrollTop, 0, what);
    // A script that sets the text while the preview shows: the preview follows it.
    input.value = "# Changed\n\nNow **this**";
    assert.ok(c.previewing(), what);
    assert.equal(find(c.preview, (n) => n.tagName === "H3")?.textContent, "Changed", `${what}: redrawn`);
    // Typing (an input event) while the preview shows redraws it too.
    input.value = "Typed";
    input.fire("input");
    assert.ok(c.preview.textContent.includes("Typed"), what);
    // Sent or saved (emptied): back to writing the next one, with the focus if it had it.
    c.preview.focus();
    input.value = "";
    assert.ok(!c.previewing(), `${what}: back to writing once emptied`);
    assert.equal(c.toggle.getAttribute("aria-pressed"), "false", what);
    assert.equal(p.document.activeElement, input, what);
    // A script focusing the box (an error to fix): back to writing, focused.
    input.value = "Fix me";
    c.toggle.fire("click");
    input.focus();
    assert.ok(!c.previewing() && !input.hidden, `${what}: focus() goes back to writing`);
    assert.equal(p.document.activeElement, input, what);
  }
  return `keeps (${boxes.length} boxes)`;
}

const sections = { boxes: boxCases, toggle: toggleCases, keys: keyCases, keeps: keepCases };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
(async () => {
  const done = [];
  for (const name of chosen) {
    assert.ok(sections[name], `no section ${name}`);
    done.push(await sections[name]());
  }
  console.log(`ok: Write / Preview: ${done.join(", ")}`);
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
