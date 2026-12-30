// Cases for Edit / Preview on the web UI's Markdown text boxes (ui/md-preview.js), in six
// sections that tests/ui.rs runs one by one (or all, with no argument):
// - boxes: the chat composer, a sign-off's note, the skill editor and the plan editor's
//   Describe tab each have the switch, and each preview is what the page shows later, run
//   through the page's own code (auditNote, openSkill, promptNode, the feed's bubble).
// - toggle: the switch is Edit | Preview, a radio group at the box's top left whose
//   aria-checked says which shows, the preview is a region in the tab order, and both
//   themes meet WCAG AA.
// - keys: Ctrl+Shift+P switches while the box, its preview or the switch has the focus, and
//   nothing else; the arrow keys move between Edit and Preview.
// - keeps: switching keeps the text, the cursor and the scroll position.
// - hints: under each box a muted hint says what it takes (Markdown, @ and # only where they
//   suggest, Ctrl+Shift+P), and in Plan mode and the plan editor's Text view, that the plan
//   is colored as you type and @, # and key= suggest; each describes its box.
// - topic: a knowledge topic's box starts at 8 lines and grows, with its hint and size on one
//   line; its preview's headings have their own sizes, its code no ligatures, and a note says
//   that Mermaid diagrams show as code.
"use strict";
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { app, loadApp, statement, take } = require("./app-loader.cjs");

const ui = path.join(path.dirname(__dirname), "ui");
const read = (file) => fs.readFileSync(path.join(ui, file), "utf8");
const tools = read("tools.js");
const eol = String.fromCharCode(10);
// tools.js's code under test (app.js's comes from tests/app-loader.cjs).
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
  removeAttribute(name) { this.attrs.delete(name); }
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
      h("div", { id: "chat-card", class: "composer-card" },
        h("label", { for: "chat-input", class: "visually-hidden", id: "chat-label" }, "Message"),
        h("textarea", { id: "chat-input", rows: "1", "aria-describedby": "chat-audience chat-lookup-preview chat-error" }),
        h("div", { class: "composer-footer" }, h("button", { type: "submit", class: "btn primary" }, "Send")))),
    h("form", { id: "plan-describe" },
      h("div", { class: "field", id: "plan-draft-note-field" },
        h("label", { for: "plan-draft-note" }, "What should change?"),
        h("textarea", { id: "plan-draft-note", "aria-describedby": "plan-draft-note-hint" })),
      h("div", { class: "field" },
        h("label", { for: "plan-draft-goal" }, "What should the plan do?"),
        h("textarea", { id: "plan-draft-goal", "aria-describedby": "plan-draft-goal-hint" }))),
    h("section", { id: "approvals-panel" }, h("span", { id: "approvals-count" }), h("ul", { id: "approvals-list" })),
    h("div", { id: "panel-skills" }),
    h("dialog", { id: "run-dialog" }, h("section", { id: "run-sharing", hidden: "" }, h("div", { id: "run-sharing-body" })),
      h("div", { id: "run-report" }), h("button", { id: "run-edit-skill", hidden: "" }), h("button", { id: "run-edit-topic", hidden: "" }),
      h("button", { id: "run-delete-topic", hidden: "" }),
      h("button", { id: "run-close" })));
  const $ = (selector) => find(document.body, (n) => n instanceof Element && `#${n.id}` === selector) ?? null;
  let served = null;
  const context = loadApp({
    Node, document, console,
    state: { approvals },
    // tools.js's state, where its skill form keeps its fields.
    tools: {},
    loadTools: async () => {},
  });
  Object.assign(context, {
    $,
    api: async () => served,
    toast: (text) => { throw new Error(text); },
    runDialogFor: () => {},
    previewText: () => "Preview", openPreview: () => {}, approvalChanges: () => null,
    chatRefs: () => ({ mentions: new Map(), issues: null }),
  });
  vm.runInContext(read("markdown.js"), context, { filename: "markdown.js" });
  vm.runInContext(read("md-preview.js"), context, { filename: "md-preview.js" });
  vm.runInContext([
    statement("const openAuditNotes ="), statement("const expandedPrompts ="), statement("let shownTopic ="),
    statement("const PROMPT_LINES ="), slice(tools, "let fieldSeq = 0;", "async function loadTools("), fn(tools, "buildSkillsPanel"),
  ].join(eol), context, { filename: "page" });
  const run = (code) => vm.runInContext(code, context);
  return {
    document, $, run, h,
    serve: (body) => { served = body; },
    ...run("({ mdPreview, markdownShown, renderMarkdown, markdownBoxes, renderApprovals, buildSkillsPanel, auditNote, openSkill, openTopic, promptNode, showPlanHint })"),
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
      // @ and # suggest here (and only here); what describes the box stays.
      mentions: true, describedBy: "chat-audience chat-lookup-preview chat-error",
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
      what: "the Describe tab's goal", input: p.$("#plan-draft-goal"), sample: SAMPLE, describedBy: "plan-draft-goal-hint",
      later: (text) => task(1, text),
    },
    {
      what: "the Describe tab's note", input: p.$("#plan-draft-note"), sample: "Add a **review** by `#qa`.",
      describedBy: "plan-draft-note-hint",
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
    // The box sits in its wrapper, in the box's place, under its switch and over its hint.
    assert.equal(c.box.className, "md-box", what);
    assert.equal(input.parentNode, c.box, what);
    assert.deepEqual(c.box.children.map((n) => n.className),
      ["md-switch-bar", input.className, "md-preview", "muted small md-hint"], what);
    assert.equal(c.box.firstChild.firstChild, c.choice);
    assert.equal(p.mdPreview.boxOf(input), c.box);
    // Edit | Preview: two labeled options, in that order, Edit checked first.
    assert.equal(c.choice.getAttribute("role"), "radiogroup", what);
    assert.ok(c.choice.children.length === 2 && c.choice.children[0] === c.writeOption
      && c.choice.children[1] === c.previewOption, what);
    assert.deepEqual(c.choice.children.map((o) => o.textContent), ["Edit", "Preview"], what);
    for (const option of c.choice.children) {
      assert.equal(option.tagName, "BUTTON", what);
      assert.equal(option.getAttribute("type"), "button", `${what}: the switch never submits its form`);
      assert.equal(option.getAttribute("role"), "radio", what);
    }
    assert.equal(c.writeOption.getAttribute("aria-checked"), "true", what);
    assert.equal(c.previewOption.getAttribute("aria-checked"), "false", what);
    assert.equal(c.writeOption.getAttribute("aria-controls"), input.id, what);
    assert.equal(c.previewOption.getAttribute("aria-controls"), c.preview.id, what);
    assert.ok(c.preview.hidden, `${what}: writing first`);
    // A label still names the box itself, not the switch.
    const label = find(p.document.body, (n) => n.tagName === "LABEL" && n.getAttribute("for") === input.id);
    assert.ok(label || input.getAttribute("aria-label"), `${what} keeps its name`);
    if (label) assert.ok(!walk(label, (n) => n === c.choice).length, `${what}: the label holds no switch`);

    // Nothing written: the preview says so.
    input.value = "  ";
    c.previewOption.fire("click");
    assert.equal(c.preview.textContent, "Nothing to preview yet: write something first.", what);
    assert.equal(c.preview.firstChild.className, "muted small md-preview-empty");
    c.writeOption.fire("click");

    // Written: the preview is what the page shows later, as the page's own code shows it.
    input.value = box.sample;
    c.previewOption.fire("click");
    assert.ok(c.previewing(), what);
    const shown = (box.frame ?? ((preview) => preview.firstChild))(c.preview);
    const later = await box.later(box.sample);
    assert.equal(shape(shown), shape(later), `${what}: the preview looks as the text will`);
    assert.ok(walk(shown, (n) => n.tagName === "STRONG").length, `${what}: rendered as Markdown`);
    assert.equal(input.value, box.sample, `${what}: the text is kept`);
    c.writeOption.fire("click");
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
  assert.match(take("feedNode"), /el\("div", \{ class: `msg\$\{item\.self \? " self" : ""\}` \}[\s\S]*el\("div", \{ class: "msg-body" \}[\s\S]*markdownShown\.chat\(item\.text/);
  // The chat composer's switch comes and goes with it.
  assert.ok(take("updateComposer").includes("mdPreview.boxOf(chatInput).hidden = !chatting;"));
  assert.ok(take("init").includes("wireComposerFrame();"));
  assert.ok(take("wireComposerFrame").includes('$("#composer .composer-footer").prepend(bar);'));
  assert.ok(take("init").includes("markdownBoxes();"));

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
  // One control, a radio group named for what it switches; each option says what it shows,
  // aria-checked which one shows, and only the checked one is in the tab order.
  assert.equal(c.choice.getAttribute("aria-label"), "Edit or preview your message");
  for (const option of [c.writeOption, c.previewOption]) {
    assert.equal(option.getAttribute("aria-keyshortcuts"), "Control+Shift+P");
    assert.match(option.getAttribute("title"), /Ctrl\+Shift\+P/);
    assert.equal(option.getAttribute("aria-label"), null, "named by what it says");
  }
  const states = () => [c.writeOption, c.previewOption].map((o) => [o.getAttribute("aria-checked"), o.getAttribute("tabindex")]);
  input.value = "Hello **you**";
  for (const on of [true, true, false, false, true]) {
    (on ? c.previewOption : c.writeOption).fire("click");
    assert.deepEqual(states(), on ? [["false", "-1"], ["true", "0"]] : [["true", "0"], ["false", "-1"]]);
    assert.equal(c.previewing(), on, "a click on the checked option keeps it");
    assert.equal(c.preview.hidden, !on);
    assert.equal(input.hidden, on, "one of the two shows, in the same place");
    assert.deepEqual([c.writeOption.textContent, c.previewOption.textContent], ["Edit", "Preview"], "the labels stay");
    assert.equal(p.document.activeElement, null, "a click leaves the focus on the switch");
  }
  c.show(true);
  assert.deepEqual(states(), [["false", "-1"], ["true", "0"]]);
  c.show(false);
  assert.deepEqual(states(), [["true", "0"], ["false", "-1"]]);
  // The preview is in the tab order, a named region the Preview option controls.
  assert.equal(c.preview.getAttribute("tabindex"), "0");
  assert.equal(c.preview.getAttribute("role"), "region");
  assert.equal(c.preview.getAttribute("aria-label"), "Preview of your message");
  assert.equal(c.preview.id, "chat-input-preview");
  // Every box's preview has its own id, also for boxes without one (the sign-off notes).
  const ids = walk(p.document.body, (n) => n.className === "md-preview").map((n) => n.id);
  assert.equal(ids.length, 6);
  assert.equal(new Set(ids).size, ids.length, ids.join());
  const groups = walk(p.document.body, (n) => n.getAttribute?.("role") === "radiogroup");
  assert.equal(groups.length, 6);
  for (const group of groups) {
    assert.equal(group.className, "md-switch");
    assert.ok(ids.includes(group.children[1].getAttribute("aria-controls")));
    assert.ok(/^Edit or preview /.test(group.getAttribute("aria-label")));
  }
  assert.deepEqual(walk(p.$("#approvals-list"), (n) => n.className === "md-preview").map((n) => n.getAttribute("aria-label")),
    ["Preview of the note for request 1", "Preview of the note for request 2"]);

  // WCAG AA in the light and dark themes (chosen and by the system).
  const { rules, rule, color, meets, themes, count } = themeColors();
  const group = rule(".md-switch");
  const off = rule(".md-switch-option");
  assert.equal(off.background, "transparent", "an option off is on the switch's background");
  meets("an option, off", off.color, group.background, 4.5);
  meets("an option, off, hovered", rule(".md-switch-option:hover").color, group.background, 4.5);
  const on = rule('.md-switch-option[aria-checked="true"]');
  assert.deepEqual(rule('.md-switch-option[aria-checked="true"]:hover'), on, "checked, hovering changes nothing");
  meets("an option, on", on.color, on.background, 4.5);
  for (const bg of [on.background, group.background]) meets("an option's edge, on", on["border-color"], bg, 3);
  // On differs from off in more than color: bold, and an edge where off has none.
  assert.equal(on["font-weight"], "600");
  assert.match(off.border, /transparent/);
  // The switch at the box's top left.
  assert.equal(rule(".md-switch-bar")["justify-content"], "flex-start");
  const preview = rule(".md-preview");
  assert.equal(preview.background, rule("textarea").background, "the preview is on the text box's background");
  meets("the preview's text", preview.color, preview.background, 4.5);
  meets("nothing to preview", rule(".muted").color, preview.background, 4.5);
  meets("the preview's focus ring", color(rule(".md-preview:focus-visible").outline), preview.background, 3);
  meets("a message in its bubble", preview.color, rule(".msg .bubble").background, 4.5);
  meets("code in the preview", preview.color, rule(".md code").background, 4.5);
  meets("a table's head in the preview", preview.color, rule(".md th").background, 4.5);
  for (const bg of [preview.background, rule(".msg .bubble").background]) meets("a folded section", rule(".md summary").color, bg, 4.5);
  // Windows' high contrast: the checked option still shows.
  const forced = rules.find((r) => r.sel === "@media (forced-colors: active)" && r.body.includes(".md-switch-option"));
  assert.ok(forced, "the checked option shows in forced colors");
  assert.match(forced.body, /\.md-switch-option\[aria-checked="true"\]\s*\{[^}]*background: Highlight;[^}]*color: HighlightText;/);
  // The preview takes the box's place and size, and scrolls on its own.
  assert.equal(preview["overflow"], "auto");
  assert.equal(rule(".input-row > .md-box").flex, "1");
  return `toggle (${count()} color pairs, in ${Object.keys(themes).length} themes)`;
}

/// The page's CSS rules by selector, and `meets`, which asserts that two of its colors (theme
/// variables) meet a contrast ratio in the light and dark themes (chosen and by the system).
function themeColors() {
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
  return { rules, rule, color, meets, themes, count: () => checked };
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
    assert.equal(c.previewOption.getAttribute("aria-checked"), "true", what);
    assert.equal(c.writeOption.getAttribute("aria-checked"), "false", what);
    assert.equal(p.document.activeElement, c.preview, `${what}: the focus goes to the preview`);
    assert.equal(c.preview.focusedWith?.preventScroll, true, `${what}: the page doesn't jump`);
    // From the preview: back to writing, with the focus.
    e = press(c.preview, { key: "p" });
    assert.ok(e.defaultPrevented && !c.previewing(), what);
    assert.equal(c.previewOption.getAttribute("aria-checked"), "false", what);
    assert.equal(c.writeOption.getAttribute("aria-checked"), "true", what);
    assert.equal(p.document.activeElement, input, `${what}: the focus goes back to the box`);
    // From the switch itself (either option): the other view, with the focus.
    for (const option of [c.writeOption, c.previewOption]) {
      const was = c.previewing();
      option.focus();
      e = press(option);
      assert.ok(e.defaultPrevented && c.previewing() === !was, `${what}: Ctrl+Shift+P on ${option.textContent}`);
      assert.equal(p.document.activeElement, was ? input : c.preview, what);
      checked++;
    }
    // In the switch, the arrow keys check the other option and move the focus to it.
    for (const key of ["ArrowRight", "ArrowLeft", "ArrowDown", "ArrowUp"]) {
      const from = c.previewing() ? c.previewOption : c.writeOption;
      const to = from === c.writeOption ? c.previewOption : c.writeOption;
      from.focus();
      e = from.fire("keydown", { key, code: key, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false });
      assert.ok(e.defaultPrevented, `${what}: ${key} is the switch's`);
      assert.equal(c.previewing(), to === c.previewOption, `${what}: ${key} checks ${to.textContent}`);
      assert.equal(to.getAttribute("aria-checked"), "true", what);
      assert.equal(p.document.activeElement, to, `${what}: ${key} moves the focus with it`);
      checked++;
    }
    if (c.previewing()) c.writeOption.fire("click");
    input.focus();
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
        : (c.previewing() ? c.writeOption : c.previewOption).fire("click");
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
    c.previewOption.fire("click");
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
    assert.equal(c.writeOption.getAttribute("aria-checked"), "true", what);
    assert.equal(p.document.activeElement, input, what);
    // A script focusing the box (an error to fix): back to writing, focused.
    input.value = "Fix me";
    c.previewOption.fire("click");
    input.focus();
    assert.ok(!c.previewing() && !input.hidden, `${what}: focus() goes back to writing`);
    assert.equal(c.writeOption.getAttribute("aria-checked"), "true", what);
    assert.equal(p.document.activeElement, input, what);
  }
  const input = p.$("#chat-input");
  const c = p.mdPreview.attach(input, {});
  const ana = { name: "Ana Ruiz", address: "ana@contoso.com" };
  c.onValue = () => p.mdPreview.people(input, true, input.value.includes(ana.address) ? [ana] : []);
  input.value = "Ask Ana Ruiz <ana@contoso.com>";
  const chip = () => find(c.box, (n) => n.classList?.contains("md-person"));
  assert.equal(chip().firstChild.textContent, ana.name);
  assert.equal(chip().getAttribute("title"), ana.address);
  assert.match(c.hint.textContent, /adds a person's address/);
  c.show(true);
  input.value = `Please ${input.value}`;
  assert.ok(c.preview.textContent.includes(ana.address));
  assert.ok(chip().textContent.includes(ana.address));
  c.show(false);
  assert.equal(input.value, "Please Ask Ana Ruiz <ana@contoso.com>");
  input.value = "Ask Ana Ruiz";
  assert.equal(chip(), undefined);
  return `keeps (${boxes.length} boxes)`;
}

const MARKDOWN_HINT = "Markdown works: **bold**, *italic*, [link](https://…), `code`";
const PLAN_HINT = "Plans are colored as you type · Ctrl+Space suggests what goes at the caret, with what it means · @ and # suggest who runs a step, key= (like verify=) suggests its values";

function hintCases() {
  const p = page({ approvals: [approval(5)] });
  const boxes = allBoxes(p);
  for (const { input, what, mentions = false, describedBy } of boxes) {
    const c = p.mdPreview.attach(input, {});
    // Under the box, in its wrapper: a muted, small hint.
    assert.equal(c.hint.tagName, "P", what);
    assert.equal(c.hint.className, "muted small md-hint", what);
    assert.equal(c.box.lastChild, c.hint, `${what}: the hint is under the box`);
    // What it says: Markdown, @ and # only where they suggest, then Ctrl+Shift+P.
    const said = mentions
      ? `${MARKDOWN_HINT} · @ mentions a peer · # links an issue · Ctrl+Shift+P previews`
      : `${MARKDOWN_HINT} · Ctrl+Shift+P previews`;
    assert.equal(c.hint.textContent, said, what);
    // Each example of a mark, and @ and #, is code; the rest is text.
    const codes = walk(c.hint, (n) => n.tagName === "CODE").map((n) => n.textContent);
    assert.deepEqual(codes, ["**bold**", "*italic*", "[link](https://…)", "`code`", ...(mentions ? ["@", "#"] : [])], what);
    assert.ok(walk(c.hint, (n) => n instanceof Element && n !== c.hint).every((n) => n.tagName === "CODE"), what);
    // It describes its box, after what described it already.
    assert.equal(c.hint.id, `${input.id}-md-hint`, what);
    assert.equal(input.getAttribute("aria-describedby"), [describedBy, c.hint.id].filter(Boolean).join(" "), what);
    // It stays while the preview shows, so Ctrl+Shift+P is there to go back.
    c.previewOption.fire("click");
    assert.ok(!c.hint.hidden && c.box.lastChild === c.hint, what);
    c.writeOption.fire("click");
  }
  // The chat composer's hint is the one that names @ and #: init has it suggest.
  assert.match(take("markdownBoxes"), /mdPreview\.attach\(\$\("#chat-input"\), \{[^}]*\bmentions: true\b[^}]*\}\);/);
  for (const other of [/#plan-draft-goal"\), \{[^}]*\}/, /#plan-draft-note"\), \{[^}]*\}/]) {
    assert.doesNotMatch(other.exec(take("markdownBoxes"))[0], /mentions/);
  }
  assert.doesNotMatch(/mdPreview\.attach\(note, \{[^}]*\}/.exec(app)[0], /mentions/);
  assert.doesNotMatch(/mdPreview\.attach\(text, \{[^}]*\}/.exec(tools)[0], /mentions/);
  assert.match(take("init"), /planSuggestions\(\)\?\.on\(\$\("#chat-input"\), true, CHAT_SUGGEST_SOURCES/);

  // Plan's hint is in the composer's help and under the editor's Text view.
  const html = read("index.html");
  for (const [box, hint] of [["composer-input", "composer-plan-hint"], ["plan-editor-text", "plan-editor-text-hint"]]) {
    const at = html.indexOf(`<textarea id="${box}"`);
    const tag = new RegExp(`<p class="muted small plan-hint" id="${hint}" hidden>(.*?)</p>`).exec(html);
    assert.ok(at >= 0 && tag, hint);
    const before = html.slice(at, html.indexOf(tag[0]));
    if (box === "composer-input") {
      assert.match(before, /popovertarget="chat-help"[\s\S]*id="chat-help" popover/);
    } else {
      assert.match(before, new RegExp(`^<textarea id="${box}"[^>]*></textarea>\\s*$`), `${hint} is right under ${box}`);
    }
    assert.equal(tag[1].replace(/<\/?code>/g, ""), PLAN_HINT, hint);
    assert.deepEqual([...tag[1].matchAll(/<code>(.*?)<\/code>/g)].map((m) => m[1]), ["@", "#", "key=", "verify="], hint);
    assert.doesNotMatch(tag[1], /<(?!\/?code>)/, `${hint}: text and code only`);
  }
  // The composer shows it in Plan mode only (a task prompt is plain text, and Chat mode shows
  // the chat's Markdown hint in Help); the plan editor whenever it opens,
  // its Builder view hiding it with the plan's text box.
  assert.match(take("updateComposer"), /const plan = state\.mode === "plan";[\s\S]*const input = \$\("#composer-input"\);[\s\S]*showPlanHint\(input, \$\("#composer-plan-hint"\), plan\);/);
  assert.ok(take("wireComposerFrame").includes('$("#chat-help").append(box.querySelector(".md-hint"));'));
  assert.match(take("openPlanEditor"), /const editor = \$\("#plan-editor-text"\);[\s\S]*showPlanHint\(editor, \$\("#plan-editor-text-hint"\), true\);/);
  const { rules, rule, meets, count } = themeColors();
  const builder = rules.find((r) => r.sel.split(",").map((s) => s.trim()).includes('.editor-body[data-view="builder"] #plan-editor-text-hint'));
  assert.ok(builder && /display: none/.test(builder.body) && builder.sel.includes('.editor-body[data-view="builder"] #plan-editor-text,'));

  // Shown and tied to its box while on, keeping the box's other descriptions (plan-colors.js's
  // note), in either order; hidden and untied while off.
  const input = p.h("textarea", { id: "composer-input", "aria-describedby": "composer-hint" });
  const hint = p.h("p", { id: "composer-plan-hint", hidden: "" });
  for (const mode of ["plan", "task", "plan", "chat", "plan"]) {
    p.showPlanHint(input, hint, mode === "plan");
    assert.equal(hint.hidden, mode !== "plan", mode);
    assert.equal(input.getAttribute("aria-describedby"), mode === "plan" ? "composer-hint composer-plan-hint" : "composer-hint", mode);
  }
  input.setAttribute("aria-describedby", "composer-plan-hint composer-input-note");
  p.showPlanHint(input, hint, true);
  assert.equal(input.getAttribute("aria-describedby"), "composer-input-note composer-plan-hint", "described once");
  p.showPlanHint(input, hint, false);
  assert.equal(input.getAttribute("aria-describedby"), "composer-input-note");
  const bare = p.h("textarea", { id: "plan-editor-text" });
  p.showPlanHint(bare, hint, true);
  assert.equal(bare.getAttribute("aria-describedby"), "composer-plan-hint");
  p.showPlanHint(bare, hint, false);
  assert.equal(bare.getAttribute("aria-describedby"), null, "no empty description left");

  // Muted text, AA where the hints sit, in both themes: the page, its panels and dialogs,
  // a field's background, and the sign-off panel; code in them is the same color.
  for (const sel of [".md-hint", ".plan-hint"]) {
    assert.equal(rule(sel).color, "var(--muted)", sel);
    assert.equal(rule(sel).margin, "0", sel);
    assert.equal(rule(`${sel} code`).color, undefined, `${sel} code keeps the hint's color`);
    assert.equal(rule(`${sel} code`).background, undefined, `${sel} code keeps the hint's background`);
  }
  for (const bg of ["var(--bg)", "var(--surface)", "var(--surface-2)", rule(".approvals-panel").background]) {
    meets("a hint", "var(--muted)", bg, 4.5);
  }
  return `hints (${boxes.length} boxes and 2 plan boxes, ${count()} color pairs)`;
}

function topicCases() {
  const p = page();
  const { node, input, size } = p.run('topicEditor("kb-text", () => "releases", (text) => text)');
  p.document.body.append(node);
  const c = p.mdPreview.attach(input, {});
  const { rule } = themeColors();
  const px = (value) => Number(/^([\d.]+)px$/.exec(value)?.[1]);

  // One line under the box: the hint, then the size, which counts as the text changes.
  input.value = "Ship it";
  const foot = c.box.lastChild;
  assert.deepEqual(foot.children.map((n) => n.textContent),
    [`${MARKDOWN_HINT} · Ctrl+Shift+P previews`, "Size: 7 characters"]);
  assert.equal(foot.className, "md-foot");
  assert.equal(rule(".md-foot").display, "flex");
  assert.equal(rule(".md-foot")["justify-content"], "space-between", "the size is at the line's right end");
  assert.equal(walk(node, (n) => /^Size: /.test(n.textContent ?? "") && n.tagName === "P").length, 1, "the size shows once");
  assert.equal(input.getAttribute("aria-describedby"), "kb-text-size kb-text-md-hint", "both describe the box");

  // 8 lines, then as many as the text has: by field-sizing, or by its rows without it.
  assert.equal(input.getAttribute("rows"), "8");
  assert.equal(input.rows, 8, "a short text keeps 8 lines");
  input.value = "line\n".repeat(19);
  assert.equal(input.rows, 20, "a longer one gets its own");
  input.value = "short";
  assert.equal(input.rows, 8);
  // Laid out, 20 px a line in a box of at least 8: the lines a paragraph wraps to count too.
  p.run('globalThis.getComputedStyle = () => ({ lineHeight: "20px" })');
  let wrapped = 10;
  Object.defineProperty(input, "clientHeight", { configurable: true, get: () => (input.hidden ? 0 : 20 * Math.max(8, input.rows)) });
  Object.defineProperty(input, "scrollHeight", { configurable: true, get: () => (input.hidden ? 0 : Math.max(20 * wrapped, input.clientHeight)) });
  input.value = "one long paragraph";
  assert.equal(input.rows, 10, "a line that wraps to ten gets ten");
  // In its preview it can't be measured: counted again (as the topic's name changes), it keeps
  // its rows, back in Edit too; emptied, it goes back to 8.
  c.show(true);
  size();
  assert.equal(input.rows, 10, "previewed, it keeps its ten");
  c.show(false);
  assert.equal(input.rows, 10);
  c.show(true);
  input.value = "";
  assert.equal(input.rows, 8, "emptied in its preview, it starts again");
  wrapped = 3;
  input.value = "a shorter one";
  assert.equal(input.rows, 8);
  for (const k of ["clientHeight", "scrollHeight"]) Object.defineProperty(input, k, { value: 0, writable: true });
  assert.ok(input.classList.contains("topic-text"));
  const box = rule(".md-box > .topic-text");
  assert.equal(box["field-sizing"], "content");
  assert.match(box["min-height"], /\b8lh\b/);
  assert.equal(box["max-height"], rule(".md-preview")["max-height"], "its preview has room for as much");

  // The preview's headings are headings, each level smaller than the one above it, the last
  // no smaller than the text.
  const preview = (text) => {
    input.value = text;
    c.show(true);
    return c.preview;
  };
  const heads = walk(preview("# One\n\n## Two\n\n### Three\n\n#### Four\n\nText"), (n) => /^H\d$/.test(n.tagName));
  assert.deepEqual(heads.map((n) => [n.tagName, n.textContent]), [["H3", "One"], ["H4", "Two"], ["H5", "Three"], ["H6", "Four"]]);
  const sizes = [...heads.map((n) => px(rule(`.md ${n.tagName.toLowerCase()}`)["font-size"])), px(rule(".md")["font-size"])];
  for (let i = 1; i < 4; i++) assert.ok(sizes[i - 1] > sizes[i], `heading sizes ${sizes.join()}`);
  assert.ok(sizes[3] >= sizes[4], `heading sizes ${sizes.join()}`);

  // --> stays three characters, in the preview's code and in every box with the switch, also
  // a sign-off's note, whose own rule resets its font.
  for (const sel of [".md code", ".md-box > textarea", ".task.approval .approval-note"]) {
    assert.equal(rule(sel)["font-variant-ligatures"], "none", sel);
  }

  // A Mermaid block shows as code under a note that says so, wherever it is; other blocks,
  // and Mermaid only written about, get no note.
  const notes = () => walk(c.preview, (n) => n.className === "muted small md-preview-note").map((n) => n.textContent);
  const NOTE = ["Mermaid diagrams show as code here."];
  for (const text of ["```mermaid\ngraph TD\n  a --> b\n```", "Flow:\n\n```Mermaid\ngraph TD\n  a --> b\n```\n\n```mermaid\npie\n```"]) {
    preview(text);
    assert.deepEqual(notes(), NOTE, text);
    assert.equal(c.preview.firstChild.textContent, NOTE[0], "above what it is about");
    assert.ok(find(c.preview, (n) => n.tagName === "CODE").textContent.includes("a --> b"), "the diagram's code shows");
  }
  for (const text of ["```sh\nmermaid --help\n```", "Use `mermaid`.", "````md\n```mermaid\npie\n```\n````"]) {
    preview(text);
    assert.deepEqual(notes(), [], text);
  }
  // The other boxes' previews say it too.
  p.markdownBoxes();
  for (const id of ["#chat-input", "#plan-draft-goal"]) {
    const other = p.mdPreview.attach(p.$(id), {});
    p.$(id).value = "```mermaid\npie\n```";
    other.show(true);
    assert.equal(other.preview.firstChild.textContent, NOTE[0], id);
  }
  return "topic";
}

const sections = { boxes: boxCases, toggle: toggleCases, keys: keyCases, keeps: keepCases, hints: hintCases, topic: topicCases };
const chosen = process.argv[2] ? [process.argv[2]] : Object.keys(sections);
(async () => {
  const done = [];
  for (const name of chosen) {
    assert.ok(sections[name], `no section ${name}`);
    done.push(await sections[name]());
  }
  console.log(`ok: Edit / Preview: ${done.join(", ")}`);
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
